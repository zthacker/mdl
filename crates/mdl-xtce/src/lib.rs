//! MDL's XTCE importer: OMG XTCE space system definitions (versions 1.0
//! to 1.3) read as an MDL bundle, as `spec/xtce.md` in the MDL repository
//! describes.
//!
//! XTCE describes whole packets. [`read`] makes each concrete sequence
//! container a packet of one set, each parameter in it a field and a
//! catalog param, and the restriction criteria of the containers it
//! inherits from its identify keys. Aggregates become one field per
//! member. Each concrete MetaCommand becomes a catalog command and a
//! command packet: the arguments and container entries of every
//! meta-command it inherits from, root first, an assigned argument or a
//! FixedValueEntry being a constant. Whatever the XTCE says that MDL can't
//! represent is reported, never dropped: as an error when leaving it out
//! would change a decoded or encoded value, as a warning otherwise.
//!
//! ```
//! use mdl::source::Sources;
//!
//! let mut sources = Sources::new();
//! sources.add("sat.xml", r#"
//! <SpaceSystem name="Sat" xmlns="http://www.omg.org/spec/XTCE/20180204">
//!   <TelemetryMetaData>
//!     <ParameterTypeSet>
//!       <IntegerParameterType name="Id" signed="false">
//!         <IntegerDataEncoding sizeInBits="8"/>
//!       </IntegerParameterType>
//!       <FloatParameterType name="Volts">
//!         <UnitSet><Unit>V</Unit></UnitSet>
//!         <IntegerDataEncoding sizeInBits="16">
//!           <DefaultCalibrator>
//!             <PolynomialCalibrator>
//!               <Term coefficient="0" exponent="0"/>
//!               <Term coefficient="0.001" exponent="1"/>
//!             </PolynomialCalibrator>
//!           </DefaultCalibrator>
//!         </IntegerDataEncoding>
//!       </FloatParameterType>
//!     </ParameterTypeSet>
//!     <ParameterSet>
//!       <Parameter name="PacketId" parameterTypeRef="Id"/>
//!       <Parameter name="BusVoltage" parameterTypeRef="Volts"/>
//!     </ParameterSet>
//!     <ContainerSet>
//!       <SequenceContainer name="Header" abstract="true">
//!         <EntryList><ParameterRefEntry parameterRef="PacketId"/></EntryList>
//!       </SequenceContainer>
//!       <SequenceContainer name="Power">
//!         <EntryList><ParameterRefEntry parameterRef="BusVoltage"/></EntryList>
//!         <BaseContainer containerRef="Header">
//!           <RestrictionCriteria>
//!             <Comparison parameterRef="PacketId" value="7"/>
//!           </RestrictionCriteria>
//!         </BaseContainer>
//!       </SequenceContainer>
//!     </ContainerSet>
//!   </TelemetryMetaData>
//! </SpaceSystem>
//! "#);
//! let parsed = mdl_xtce::read(sources.iter(), &mdl_xtce::Options::default()).unwrap();
//! let packet = &parsed.bundle.sets[0].packets[0];
//! assert_eq!(packet.name, "Power");
//! assert!(parsed.bundle.catalog.params.contains_key("sat.busvoltage"));
//! ```

use std::collections::BTreeMap;

use mdl::ir::{Catalog, Family, Locator, Scalar};
use mdl::read::read_bundle_value;
use mdl::source::{Parsed, SourceDiagnostic, SourceFile};

mod ancillary;
mod calibration;
mod import;
mod names;
mod out;
mod report;
mod space;
mod time;
mod types;
mod units;
mod xml;

#[cfg(test)]
mod tests;

use import::Import;
use report::Report;
use space::Tree;
use xml::El;

/// What an XTCE diagnostic is about. The codes are stable once released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Code {
    /// Text that isn't well-formed XML (with namespaces), or has a DTD.
    Syntax,
    /// A document that isn't XTCE: its root isn't a SpaceSystem in an
    /// XTCE namespace, in none, or in a misspelling of XTCE 1.2's or 1.3's
    /// that MDL reads. Also no documents at all.
    Document,
    /// Something XTCE doesn't allow: a missing attribute, a value that
    /// isn't a number, a container that inherits from itself.
    Invalid,
    /// A reference that names nothing.
    Reference,
    /// Two items of one kind with one name in a SpaceSystem (SpaceSystems
    /// among them), or two root SpaceSystems with one name.
    Duplicate,
    /// A name that can't become an MDL name, or two that become the same.
    Name,
    /// Something MDL can't represent, whose absence would change a decoded
    /// or encoded value. The bundle isn't built.
    Unsupported,
    /// Something MDL doesn't keep that doesn't change decoded or encoded
    /// values: a warning.
    Ignored,
    /// An XTCE name changed to fit MDL's rules for names: a warning.
    Renamed,
    /// Something imported that MDL encodes or decodes differently from
    /// Yamcs: a warning naming the difference.
    Differs,
    /// A document read as XTCE whose root isn't in an XTCE namespace: in
    /// none, or in a misspelling of XTCE 1.2's or 1.3's. A warning.
    Namespace,
    /// Something XTCE leaves open, read the one way that fits, saying how
    /// it was read: a check in a value's encoding, read as the value
    /// holding a check over the packet's bytes before it. A warning.
    Inferred,
    /// A departure from XTCE the import's options accept, read its one way,
    /// saying what XTCE requires. A warning.
    Departure,
    /// Import options the import can't follow: a family named and joined,
    /// a joined family the build doesn't define or that a binary import
    /// can't join, an alias or version that disagrees with it, a
    /// referring import given no catalog, alias namespaces that are none,
    /// empty, with whitespace at an end, or given twice, or a time
    /// parameter that names no absolute time parameter the packets hold,
    /// or none when they hold several.
    Options,
    /// An alias in a refer namespace that names no param or command of
    /// the catalog the import is given.
    Catalog,
}

impl Code {
    /// Every code, for tools that map a diagnostic's code back.
    pub const ALL: &'static [Code] = &[
        Code::Syntax,
        Code::Document,
        Code::Invalid,
        Code::Reference,
        Code::Duplicate,
        Code::Name,
        Code::Unsupported,
        Code::Ignored,
        Code::Renamed,
        Code::Differs,
        Code::Namespace,
        Code::Inferred,
        Code::Departure,
        Code::Options,
        Code::Catalog,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Code::Syntax => "xtce.syntax",
            Code::Document => "xtce.document",
            Code::Invalid => "xtce.invalid",
            Code::Reference => "xtce.reference",
            Code::Duplicate => "xtce.duplicate",
            Code::Name => "xtce.name",
            Code::Unsupported => "xtce.unsupported",
            Code::Ignored => "xtce.ignored",
            Code::Renamed => "xtce.renamed",
            Code::Differs => "xtce.differs",
            Code::Namespace => "xtce.namespace",
            Code::Inferred => "xtce.inferred",
            Code::Departure => "xtce.departure",
            Code::Options => "xtce.options",
            Code::Catalog => "xtce.catalog",
        }
    }
}

/// How packet, field and struct type names are made from XTCE names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Naming {
    /// A name as XTCE has it, qualified by its SpaceSystems only where
    /// items in different ones share it (`HK`, or `EPS_HK` and
    /// `ADCS_HK`). Adding a second `HK` elsewhere renames the first.
    #[default]
    Short,
    /// Every name qualified by its SpaceSystems below the root (`EPS_HK`
    /// even when it's the only `HK`), so names don't change as documents
    /// grow.
    Qualified,
}

/// Whether an import defines the catalog names its parameters and
/// meta-commands are given, or refers to names another input defines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum CatalogRole {
    /// Each parameter and meta-command is a catalog param or command,
    /// named by its alias in the first of the alias namespaces that holds
    /// one, else by its SpaceSystem path and name.
    #[default]
    Define,
    /// The catalog is another input's (a build's catalog owner), and the
    /// import adds nothing to it. A parameter with an alias in one of the
    /// alias namespaces maps to the param of that name, which validation
    /// checks the catalog has; one without maps to none. A meta-command
    /// with one encodes the command of that name; one without is left out,
    /// with a warning that names it. The import reads that catalog from
    /// its [`Context`], which must give one.
    Refer,
}

/// A departure from XTCE that an import can be told to accept, where it
/// has one reading. Each occurrence is read that way, with a warning
/// naming what XTCE requires; without it, each is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Departure {
    /// A `value` attribute on a LocationInContainerInBits in place of the
    /// FixedValue child XTCE requires, read as that FixedValue's content.
    LocationValue,
    /// A Variable string that says nothing of its size: its DynamicValue
    /// reads Yamcs's `_yamcs_ignore`, and it has neither a TerminationChar
    /// nor a LeadingSize. Read as text that runs to the end of the packet.
    UnsizedString,
}

impl Departure {
    /// Every departure, for tools that list or read them by name.
    pub const ALL: &'static [Departure] = &[Departure::LocationValue, Departure::UnsizedString];

    /// Its name in import options and build files.
    pub fn name(self) -> &'static str {
        match self {
            Departure::LocationValue => "location_value",
            Departure::UnsizedString => "unsized_string",
        }
    }

    /// The departure of this name, if MDL reads one.
    pub fn from_name(name: &str) -> Option<Departure> {
        Departure::ALL
            .iter()
            .copied()
            .find(|departure| departure.name() == name)
    }
}

/// Catalog names given from outside the documents, each read as an MDL
/// alias written on that item would be: a parameter or meta-command by its
/// path (`/Sat/Eps/BusVolts`), an argument by the path of the meta-command
/// that declares it, then its name (`/Sat/SetMode/Mode`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Aliases {
    pub parameters: BTreeMap<String, String>,
    pub commands: BTreeMap<String, String>,
    pub arguments: BTreeMap<String, String>,
}

impl Aliases {
    pub fn new() -> Self {
        Aliases::default()
    }

    pub fn with_parameter(mut self, path: impl Into<String>, name: impl Into<String>) -> Self {
        self.parameters.insert(path.into(), name.into());
        self
    }

    pub fn with_command(mut self, path: impl Into<String>, name: impl Into<String>) -> Self {
        self.commands.insert(path.into(), name.into());
        self
    }

    pub fn with_argument(mut self, path: impl Into<String>, name: impl Into<String>) -> Self {
        self.arguments.insert(path.into(), name.into());
        self
    }

    /// Whether it names nothing.
    pub fn is_empty(&self) -> bool {
        self.parameters.is_empty() && self.commands.is_empty() && self.arguments.is_empty()
    }
}

/// What XTCE doesn't say about the bundle.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Options {
    /// The family's name. By default, the first root SpaceSystem's name,
    /// lowercased, with `_` for anything other than letters and digits.
    pub family: Option<String>,
    /// The set's name. By default, the family's.
    pub set: Option<String>,
    /// Where the asset's own id is. By default, a fixed value: the first
    /// root SpaceSystem's name.
    pub alias: Option<Locator>,
    pub naming: Naming,
    pub catalog: CatalogRole,
    /// The alias namespaces a parameter's, meta-command's or argument's
    /// catalog name is read from, in order: the first that holds an alias
    /// for it gives the name (a member's name adds its part to its
    /// parameter's). By default, `MDL` alone.
    pub alias_namespaces: Vec<String>,
    /// Alias namespaces that name another input's catalog items, for an
    /// import that defines the rest ([`CatalogRole::Define`]): a parameter
    /// or meta-command with an alias in the first of them that holds one
    /// maps onto the param or command of that name, as every aliased item
    /// of a referring import does, and adds nothing to the catalog. The
    /// name must be in the catalog the import's [`Context`] gives, which
    /// must give one. By default, none.
    pub refer_namespaces: Vec<String>,
    /// A family another input defines, which the import's set is another
    /// layout version of: the import defines no family, and its fields
    /// take that family's byte order. Its [`Context`] gives the family.
    pub join: Option<String>,
    /// The set's version, which a joined family with a version locator
    /// reads from each payload to choose the set.
    pub set_version: Option<Scalar>,
    /// The absolute time parameter whose time stamp is the set's event
    /// time, by its path (`/Sat/Header/PacketTime`) or, if no other has
    /// it, its name. Needed only when the packets hold more than one: one
    /// alone is the event time.
    pub time_parameter: Option<String>,
    /// The departures from XTCE the import reads, each its one way, with a
    /// warning at each occurrence. By default, none.
    pub departures: Vec<Departure>,
    /// Catalog names from outside the documents, read before their alias
    /// namespaces. By default, none.
    pub aliases: Aliases,
}

/// What the rest of a build defines, which an import reads: the catalog a
/// referring import maps onto, and the families one can join.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Context<'b> {
    pub catalog: Option<&'b Catalog>,
    pub families: &'b [Family],
}

impl<'b> Context<'b> {
    pub fn new() -> Self {
        Context::default()
    }

    pub fn with_catalog(mut self, catalog: &'b Catalog) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub fn with_families(mut self, families: &'b [Family]) -> Self {
        self.families = families;
        self
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            family: None,
            set: None,
            alias: None,
            naming: Naming::default(),
            catalog: CatalogRole::default(),
            alias_namespaces: vec!["MDL".to_string()],
            refer_namespaces: Vec::new(),
            join: None,
            set_version: None,
            time_parameter: None,
            departures: Vec::new(),
            aliases: Aliases::default(),
        }
    }
}

impl Options {
    pub fn new() -> Self {
        Options::default()
    }

    pub fn with_family(mut self, name: impl Into<String>) -> Self {
        self.family = Some(name.into());
        self
    }

    pub fn with_set(mut self, name: impl Into<String>) -> Self {
        self.set = Some(name.into());
        self
    }

    pub fn with_alias(mut self, alias: Locator) -> Self {
        self.alias = Some(alias);
        self
    }

    pub fn with_naming(mut self, naming: Naming) -> Self {
        self.naming = naming;
        self
    }

    pub fn with_catalog(mut self, role: CatalogRole) -> Self {
        self.catalog = role;
        self
    }

    pub fn with_alias_namespaces(
        mut self,
        namespaces: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.alias_namespaces = namespaces.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_refer_namespaces(
        mut self,
        namespaces: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.refer_namespaces = namespaces.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_join(mut self, family: impl Into<String>) -> Self {
        self.join = Some(family.into());
        self
    }

    pub fn with_set_version(mut self, version: Scalar) -> Self {
        self.set_version = Some(version);
        self
    }

    pub fn with_time_parameter(mut self, parameter: impl Into<String>) -> Self {
        self.time_parameter = Some(parameter.into());
        self
    }

    pub fn with_departures(mut self, departures: impl IntoIterator<Item = Departure>) -> Self {
        self.departures = departures.into_iter().collect();
        self
    }

    pub fn with_aliases(mut self, aliases: Aliases) -> Self {
        self.aliases = aliases;
        self
    }
}

/// Read a bundle from XTCE documents, each holding a root SpaceSystem.
/// References may cross files (`/OtherRoot/Sub/Param`).
///
/// On success, the warnings are what was left out without changing any
/// decoded or encoded value, and where MDL encodes a command otherwise
/// than Yamcs. On failure, every problem is reported, warnings
/// included, in file order and then by position.
///
/// An import that refers to another input's catalog or joins another
/// input's family is read with [`read_with`], which gives it them.
pub fn read<'a>(
    files: impl IntoIterator<Item = SourceFile<'a>>,
    options: &Options,
) -> Result<Parsed, Vec<SourceDiagnostic>> {
    read_with(files, options, Context::default())
}

/// [`read`], with what the rest of the build defines: the catalog a
/// referring import maps onto, and the family it joins.
pub fn read_with<'a>(
    files: impl IntoIterator<Item = SourceFile<'a>>,
    options: &Options,
    context: Context<'_>,
) -> Result<Parsed, Vec<SourceDiagnostic>> {
    let files: Vec<SourceFile<'a>> = files.into_iter().collect();
    if files.is_empty() {
        return Err(vec![SourceDiagnostic::error(
            Code::Document.as_str(),
            "there are no XTCE documents to read",
        )]);
    }
    let mut report = Report::new(&files, &options.departures);
    let documents: Vec<_> = files
        .iter()
        .filter_map(|file| xml::parse(*file, &mut report).map(|document| (*file, document)))
        .collect();
    let roots: Vec<El<'_>> = documents
        .iter()
        .map(|(file, document)| El::new(document.root_element(), *file))
        .collect();
    let tree = Tree::build(&roots, &mut report);
    let built = Import::new(&tree, &mut report, options, context).bundle(options);
    match built {
        Some((value, map)) if !report.has_errors() => match read_bundle_value(&value) {
            Ok(loaded) => {
                let mut parsed = Parsed::new(loaded.value, map);
                parsed.warnings = report.finish();
                Ok(parsed)
            }
            Err(err) => {
                report.push(map.locate_read_error(&err));
                Err(report.finish())
            }
        },
        _ => Err(report.finish()),
    }
}
