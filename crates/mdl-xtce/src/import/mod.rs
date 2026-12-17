//! Sequence containers as packets, the parameters in them as fields and
//! catalog params, and the bundle around them.
//!
//! A concrete container is a packet: its entries are those of every
//! container it inherits from, root first, then its own, all placed from
//! the start of the packet, as XTCE places them. The restriction criteria
//! on each BaseContainer along the way become the packet's identify keys.
//! A container's entries and criteria mean the same in every packet built
//! on it (criteria test only the entries above them, as XTCE evaluates
//! them), so each is worked out once.
//!
//! A container embedded with a ContainerRefEntry is a struct type, and so
//! are the elements of an array or a repeated parameter that are
//! aggregates. Struct types are named once every packet is known.
//!
//! A concrete MetaCommand is a catalog command and a command packet
//! (`commands`).
//!
//! A container's own BinaryEncoding gives it a size, which pads its
//! entries, and checks over the packet's bytes, which turn the parameters
//! holding them into checksum entries (`encoding`).

use std::collections::{BTreeMap, BTreeSet};

use mdl::ir::{BitOrder, ByteOrder, Encoding, Family, Frame, Locator, ParamType};
use mdl::source::{Severity, SourceDiagnostic, SourceId, SourceMap, Span};
use mdl::validate::closest;
use serde_json::Value;

use crate::ancillary::{self, Mark};
use crate::names::{catalog_part, identifier, qualified, token};
use crate::out::Object;
use crate::report::Report;
use crate::space::{Kind, Tree};
use crate::types::{Order, Raw, Scalar, Shape, Types, description};
use crate::xml::{self, El, Expect};
use crate::{Aliases, CatalogRole, Code, Context, Naming, Options};

mod arguments;
mod commands;
mod conditions;
mod contexts;
mod emit;
mod encoding;
mod entries;
mod time;
mod values;
mod verifiers;

/// A parameter, or a member of an aggregate one: its SpaceSystem, its
/// name, and the path of members.
type ParamKey<'d> = (usize, &'d str, Vec<&'d str>);

/// An element's identity, across files.
type ElId = (SourceId, usize);

/// A container's fields so far, by the parameter or member each reads.
type Fields<'d> = Vec<(ParamKey<'d>, Known)>;

/// Parameters by SpaceSystem and name.
type Lost<'d> = BTreeSet<(usize, &'d str)>;

/// What an entry, a condition or an identify key can refer to: the fields
/// decoded before it in its MDL container, and the parameters the
/// containers above would have added had they imported. That they didn't
/// was reported, so a reference to one of those isn't reported again.
#[derive(Clone, Default)]
struct Earlier<'d> {
    fields: Fields<'d>,
    lost: Lost<'d>,
}

impl<'d> Earlier<'d> {
    fn field(&self, key: &ParamKey<'d>) -> Option<&Known> {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, known)| known)
    }

    /// Whether `key` is a parameter, or a member of one, that a container
    /// above would have added.
    fn lost(&self, key: &ParamKey<'d>) -> bool {
        self.lost.contains(&(key.0, key.1))
    }

    /// These, and `more` decoded since.
    fn with(&self, more: &[(ParamKey<'d>, Known)]) -> Earlier<'d> {
        let mut earlier = self.clone();
        earlier.fields.extend(more.iter().cloned());
        earlier
    }
}

fn id(el: &El<'_>) -> ElId {
    (el.file.id(), el.node.range().start)
}

struct Param<'d> {
    key: ParamKey<'d>,
    el: El<'d>,
    kind: ParamKind<'d>,
    description: Option<(String, Span)>,
}

/// What a catalog param is: a scalar's, or a composite's vector (§4.1).
enum ParamKind<'d> {
    Scalar(Box<Scalar<'d>>),
    /// `vec3` or `quat`, in its source's frame and its members' unit.
    Vector {
        ty: &'static str,
        frame: (Frame, Span),
        unit: Option<(String, Span)>,
    },
}

/// A composite (§4.1): one vec3 or quat sample from a marked aggregate's
/// member fields.
#[derive(Clone)]
struct Composite {
    canonical: (String, Span),
    frame: (Frame, Span),
    /// The member fields, in MDL's order: x, y, z or w, x, y, z.
    members: Vec<(String, Span)>,
}

/// A field, as conditions, identify keys, counts and lengths see it.
#[derive(Clone)]
struct Known {
    name: String,
    ty: &'static str,
    raw: Raw,
    /// The values it holds, for an integer field.
    domain: Option<values::Domain>,
    /// How many bytes it holds, for a bytes field of a fixed length with
    /// no terminator or size tag.
    bytes: Option<u32>,
}

#[derive(Clone)]
enum Entry<'d> {
    Field(Box<Field<'d>>),
    Array(Box<ArrayField<'d>>),
    Struct(Box<StructField<'d>>),
    Padding {
        bits: u32,
        span: Span,
        when: Option<Object>,
    },
    Checksum(Box<ChecksumField<'d>>),
}

impl Entry<'_> {
    /// The XTCE entry it comes from, for an entry that one does.
    fn span(&self) -> Option<Span> {
        match self {
            Entry::Field(field) => Some(field.span),
            Entry::Array(array) => Some(array.span),
            Entry::Struct(inner) => Some(inner.span),
            Entry::Checksum(checksum) => Some(checksum.span),
            Entry::Padding { .. } => None,
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Entry::Field(field) => Some(&field.name),
            Entry::Array(array) => Some(&array.name),
            Entry::Struct(inner) => Some(&inner.name),
            Entry::Checksum(checksum) => Some(&checksum.name),
            Entry::Padding { .. } => None,
        }
    }

    fn offset(&self) -> Option<(u32, Span)> {
        match self {
            Entry::Field(field) => field.offset,
            Entry::Array(array) => array.offset,
            Entry::Struct(inner) => inner.offset,
            Entry::Checksum(checksum) => checksum.offset,
            Entry::Padding { .. } => None,
        }
    }

    fn conditional(&self) -> bool {
        match self {
            Entry::Field(field) => field.when.is_some(),
            Entry::Array(array) => array.when.is_some(),
            Entry::Struct(inner) => inner.when.is_some(),
            Entry::Padding { when, .. } => when.is_some(),
            Entry::Checksum(_) => false,
        }
    }
}

#[derive(Clone)]
struct Field<'d> {
    name: String,
    /// What the document calls it, where its name here differs: the IR's
    /// `vendor_name` (IR 2.5).
    vendor_name: Option<String>,
    /// The parameter or member it reads; `None` for a size tag the
    /// importer adds before a leading-size string.
    key: Option<ParamKey<'d>>,
    span: Span,
    scalar: Scalar<'d>,
    /// The length, written out, for a string or bytes field.
    length: Option<(Value, Span)>,
    canonical: Option<(String, Span)>,
    /// In a command packet: the catalog argument it encodes.
    argument: Option<(String, Span)>,
    /// In a command packet: its constant raw value.
    value: Option<(Value, Span)>,
    offset: Option<(u32, Span)>,
    when: Option<Object>,
}

#[derive(Clone)]
struct ArrayField<'d> {
    name: String,
    /// What the document calls it, where its name here differs: the IR's
    /// `vendor_name` (IR 2.5).
    vendor_name: Option<String>,
    key: Option<ParamKey<'d>>,
    span: Span,
    element: Element<'d>,
    count: (Value, Span),
    canonical: Option<(String, Span)>,
    /// In a command packet: the list argument its scalar elements encode.
    argument: Option<(String, Span)>,
    offset: Option<(u32, Span)>,
    when: Option<Object>,
}

#[derive(Clone)]
enum Element<'d> {
    Scalar(Box<Scalar<'d>>),
    Struct(TypeId<'d>),
    /// Arrays, of an array of more than one dimension or of a type of
    /// arrays.
    Array(Box<InnerArray<'d>>),
}

impl Element<'_> {
    /// What the innermost arrays hold: this element, unless it's an array.
    fn innermost(&self) -> &Self {
        let mut element = self;
        while let Element::Array(inner) = element {
            element = &inner.element;
        }
        element
    }
}

/// An array that is an element of another: its count, written out, and
/// its elements.
#[derive(Clone)]
struct InnerArray<'d> {
    count: (Value, Span),
    element: Element<'d>,
}

#[derive(Clone)]
struct StructField<'d> {
    name: String,
    /// What the document calls it, where its name here differs: the IR's
    /// `vendor_name` (IR 2.5).
    vendor_name: Option<String>,
    ty: TypeId<'d>,
    span: Span,
    offset: Option<(u32, Span)>,
    when: Option<Object>,
}

/// A parameter holding a check over the packet's bytes, which decoding
/// verifies and encoding works out.
#[derive(Clone)]
struct ChecksumField<'d> {
    name: String,
    /// What the document calls it, where its name here differs: the IR's
    /// `vendor_name` (IR 2.5).
    vendor_name: Option<String>,
    key: ParamKey<'d>,
    /// The XTCE entry.
    span: Span,
    /// The parameter's encoding: its size and byte order.
    scalar: Scalar<'d>,
    offset: Option<(u32, Span)>,
    /// The check's element.
    check: Span,
    /// MDL's algorithm, as the IR writes it.
    algorithm: Value,
    from_bits: Option<(u32, Span)>,
    source: CheckSource,
}

/// Where a check is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckSource {
    /// A container's BinaryEncoding (XTCE 1.3), naming the parameter
    /// holding its value.
    Container,
    /// The encoding of the parameter's type, which the value holds.
    Parameter,
    /// The encoding of the argument's type, which the value holds. The
    /// checksum's key names the argument, for messages only, so a check
    /// naming a parameter never takes it for the parameter's (one packet
    /// can't hold both today, since their entries would share a name).
    Argument,
}

/// Where a struct type comes from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TypeId<'d> {
    /// A container embedded with a ContainerRefEntry.
    Container(ElId),
    /// The elements of an array or repeated parameter (or member), and the
    /// bits of padding after each.
    Element(ParamKey<'d>, u32),
    /// The records of an array argument whose elements are aggregates.
    Record(ElId),
}

struct StructType<'d> {
    /// Its MDL name, worked out once every type is known.
    name: String,
    /// The name it's given before any qualifying: the container's, or the
    /// field's with `_element`.
    base: String,
    /// For an argument's records: its meta-command's and field's names, to
    /// tell it apart from a type of the same name.
    record: Option<(String, String)>,
    /// The embedded container's name, for a container's type: its
    /// `vendor_name` where the type's name differs (IR 2.5).
    xtce: Option<&'d str>,
    space: usize,
    span: Span,
    entries: Vec<Entry<'d>>,
    /// When fields of an embedded container's have no reading, by entry
    /// index, from their parameters' ValidityConditions.
    validity: BTreeMap<usize, conditions::Validity>,
}

/// What one container adds to the packets built on it.
#[derive(Clone)]
struct Part<'d> {
    entries: Vec<Entry<'d>>,
    fields: Fields<'d>,
    /// What its BaseContainer's restriction criteria require.
    identify: conditions::Required,
    /// Its BinaryEncoding: its size, from the start of the packet, and the
    /// checks over the packets built on it.
    encoding: encoding::ContainerEncoding<'d>,
    /// The composites of its marked aggregates.
    composites: Vec<Composite>,
}

struct Packet<'d> {
    /// Its MDL name, worked out once every packet is known.
    name: String,
    space: usize,
    el: El<'d>,
    entries: Vec<Entry<'d>>,
    /// How each identify key matches, and the criteria that say so.
    identify: BTreeMap<String, (values::Matched, Span)>,
    composites: Vec<Composite>,
    /// The field its event time is read from (§4), with the entry it
    /// comes from.
    time_field: Option<(String, Span)>,
    /// When its fields have no reading, by entry index, from their
    /// parameters' ValidityConditions.
    validity: BTreeMap<usize, conditions::Validity>,
}

const CONTAINER: Expect<'static> = Expect {
    attrs: &["name", "abstract"],
    children: &["EntryList", "BaseContainer", "BinaryEncoding"],
    ignored: &[
        "shortDescription",
        "LongDescription",
        "AliasSet",
        "AncillaryDataSet",
        "DefaultRateInStream",
        "RateInStreamSet",
        "idlePattern",
    ],
    text: false,
};

pub(crate) struct Import<'d, 'r> {
    tree: &'r Tree<'d>,
    report: &'r mut Report,
    naming: Naming,
    catalog: CatalogRole,
    /// The alias namespaces catalog names are read from, in order.
    namespaces: Vec<String>,
    /// The alias namespaces whose aliases name another input's catalog
    /// items, in order, for an import that defines the rest.
    refer_namespaces: Vec<String>,
    /// The parameters and members mapped onto another input's params.
    referring: BTreeSet<ParamKey<'d>>,
    /// Those an alias in a refer namespace maps onto a param the catalog
    /// the import is given lacks, each with that name and its alias.
    unknown: Vec<(ParamKey<'d>, String, Span)>,
    /// Catalog names the options give, by path.
    aliases: Aliases,
    /// The items those name, each with its catalog name and the path that
    /// names it.
    given: BTreeMap<ElId, (String, String)>,
    /// The catalog a referring import maps onto, and the families it can
    /// join.
    context: Context<'r>,
    types: Types<'d>,
    /// Imported params, by catalog name; none when the import refers to
    /// another input's catalog.
    params: BTreeMap<String, Param<'d>>,
    /// The catalog name of each parameter or member imported, if it maps
    /// to one.
    names: BTreeMap<ParamKey<'d>, Option<(String, Span)>>,
    /// Each parameter or member that maps to a catalog param, as its field
    /// holds it: what a verifier's values are written in (§6.4).
    scalars: BTreeMap<ParamKey<'d>, Scalar<'d>>,
    /// Each parameter's shape, once worked out.
    shapes: BTreeMap<ElId, Option<Shape<'d>>>,
    /// Parameters some entry or comparison names.
    seen: BTreeSet<(usize, &'d str)>,
    /// Parameters some packet holds a check in, whose params are kept only
    /// if a field maps them too.
    checked: BTreeSet<ParamKey<'d>>,
    parts: BTreeMap<ElId, Option<Part<'d>>>,
    /// Struct types, by where each comes from.
    structs: BTreeMap<TypeId<'d>, StructType<'d>>,
    /// Embedded containers that couldn't be imported.
    broken: BTreeSet<ElId>,
    /// Embedded containers being worked out, outermost first.
    embedding: Vec<ElId>,
    /// Each parameter's field name, before members, and whether another
    /// parameter shares its name.
    field_names: BTreeMap<(usize, &'d str), (String, bool)>,
    /// Each parameter's own MDL ancillary data (§4.1).
    marks: BTreeMap<ElId, Mark>,
    /// The composites of the container being converted, which its part
    /// takes; an embedded container's are refused.
    composites: Vec<Composite>,
    /// Validity conditions left out, by parameter, where the cause is and
    /// what it is: the first place each was left out of and how many more
    /// (§5), said once, as a problem a shared definition has is (§8).
    left_out: BTreeMap<(&'d str, Span, String), (String, usize)>,
}

impl<'d, 'r> Import<'d, 'r> {
    pub(crate) fn new(
        tree: &'r Tree<'d>,
        report: &'r mut Report,
        options: &Options,
        context: Context<'r>,
    ) -> Self {
        Import {
            tree,
            report,
            naming: options.naming,
            catalog: options.catalog,
            namespaces: options.alias_namespaces.clone(),
            refer_namespaces: options.refer_namespaces.clone(),
            referring: BTreeSet::new(),
            unknown: Vec::new(),
            aliases: options.aliases.clone(),
            given: BTreeMap::new(),
            context,
            types: Types::default(),
            params: BTreeMap::new(),
            names: BTreeMap::new(),
            scalars: BTreeMap::new(),
            shapes: BTreeMap::new(),
            seen: BTreeSet::new(),
            checked: BTreeSet::new(),
            parts: BTreeMap::new(),
            structs: BTreeMap::new(),
            broken: BTreeSet::new(),
            embedding: Vec::new(),
            field_names: field_names(tree, options.naming),
            marks: BTreeMap::new(),
            composites: Vec::new(),
            left_out: BTreeMap::new(),
        }
    }

    /// The bundle, as JSON with its source map. `None` when there's nothing
    /// to build it from; every problem is reported.
    pub(crate) fn bundle(mut self, options: &Options) -> Option<(Value, SourceMap)> {
        let built = self.assemble(options);
        // Validity conditions left out are said whether or not the import
        // fails, so a failed one shows them too.
        self.report_left_out();
        built
    }

    fn assemble(&mut self, options: &Options) -> Option<(Value, SourceMap)> {
        self.check_namespaces()?;
        self.resolve_aliases()?;
        // A referring import's command packets take what the owner's
        // catalog says of their arguments, so it isn't read without it;
        // nor is one whose refer namespaces name items there.
        let refer = match (self.catalog, self.context.catalog) {
            (CatalogRole::Define, _) if self.refer_namespaces.is_empty() => None,
            (_, Some(catalog)) => Some(catalog),
            (CatalogRole::Refer, None) => {
                self.option_error(
                    "the import refers to another input's catalog, but isn't given it".to_string(),
                );
                return None;
            }
            (CatalogRole::Define, None) => {
                self.option_error(
                    "the import's refer namespaces name items of another input's catalog, but \
                     it isn't given it"
                        .to_string(),
                );
                return None;
            }
        };
        let joined = self.joined(options)?;
        let tree = self.tree;
        let embedded = self.embedded();
        let mut packets = Vec::new();
        for (space, el) in tree.items(Kind::Container) {
            let concrete = match el.attr("abstract") {
                Some(attr) => !xml::boolean(attr, self.report).unwrap_or(true),
                None => true,
            };
            if !concrete {
                continue;
            }
            if let Some((embedder_space, embedder)) = embedded.get(&id(&el)) {
                self.report.warning(
                    Code::Ignored,
                    el.span(),
                    format!(
                        "container {}/{} isn't a packet: {}/{embedder} embeds it, so it's a \
                         structure; mark it abstract to say so",
                        tree.path(space),
                        el.item_name().unwrap_or_default(),
                        tree.path(*embedder_space)
                    ),
                );
                continue;
            }
            if let Some(packet) = self.packet(space, el) {
                packets.push(packet);
            }
        }
        self.name_packets(&mut packets);
        // Commands add the struct types of argument records.
        let mut commands = self.commands();
        // Their verifiers name packets, and params fields map (§6.4).
        self.command_checks(&mut commands, &packets);
        self.name_types();
        self.report_unused();
        self.nested_value_checks(&packets, &commands);
        self.drop_check_params(&packets, &commands);
        self.report_unknown(&packets, &commands);
        let root = tree.spaces.first()?;
        let root_span = root.el.span();
        let (family, order) = match joined {
            // Its fields take the family's byte order, those in the other
            // stating their own.
            Some(family) => {
                let order = match family.byte_order {
                    Some(ByteOrder::Little) => Order::Little,
                    _ => Order::Big,
                };
                (family.name.clone(), order)
            }
            None => {
                let name = match &options.family {
                    Some(name) => name.clone(),
                    None => match token(root.name) {
                        Some(name) => name,
                        None => {
                            self.report.error(
                                Code::Name,
                                root_span,
                                format!(
                                    "no family name can be made from SpaceSystem {}; name the \
                                     family in the import options",
                                    root.name
                                ),
                            );
                            return None;
                        }
                    },
                };
                (name, self.family_order(&packets, &commands))
            }
        };
        let set = options.set.clone().unwrap_or_else(|| family.clone());
        // A joining import defines no family: its alias is the family's.
        let (alias, metadata) = match joined {
            Some(_) => (None, None),
            None => {
                let alias = options
                    .alias
                    .clone()
                    .unwrap_or_else(|| Locator::fixed(root.name));
                // A metadata alias reads a value the link provides, which
                // its family declares; an XTCE document can't, so the
                // import does.
                let metadata = match &alias {
                    Locator::Metadata { name, .. } => Some(name.clone()),
                    _ => None,
                };
                match serde_json::to_value(alias) {
                    Ok(alias) => (Some(alias), metadata),
                    Err(err) => {
                        self.report.error(
                            Code::Invalid,
                            root_span,
                            format!("the alias option can't be written as JSON: {err}"),
                        );
                        return None;
                    }
                }
            }
        };
        let set_version = match options.set_version.as_ref().map(serde_json::to_value) {
            None => None,
            Some(Ok(version)) => Some(version),
            Some(Err(err)) => {
                self.option_error(format!(
                    "the set_version option can't be written as JSON: {err}"
                ));
                return None;
            }
        };
        // The event time (§4.2) reads time codes at static positions: the
        // set written out without it says where entries are.
        let held = self.held_times(&packets);
        let offsets = if held.is_empty() {
            None
        } else {
            let (written, _) = emit::bundle(emit::Bundle {
                root: root_span,
                params: &self.params,
                family: &family,
                order,
                alias: alias.clone(),
                metadata: metadata.clone(),
                set: &set,
                set_version: set_version.clone(),
                time: None,
                packets: &packets,
                structs: &self.structs,
                commands: &commands,
                refer,
            });
            time::written_offsets(&written)
        };
        let time = self.event_time(
            options.time_parameter.as_deref(),
            &mut packets,
            held,
            offsets.as_deref(),
        )?;
        self.clock_validity(&mut packets);
        Some(emit::bundle(emit::Bundle {
            root: root_span,
            params: &self.params,
            family: &family,
            order,
            alias,
            metadata,
            set: &set,
            set_version,
            time,
            packets: &packets,
            structs: &self.structs,
            commands: &commands,
            refer,
        }))
    }

    /// The family the import's options join, checked against them; `None`
    /// after reporting each reason it can't be joined.
    fn joined(&mut self, options: &Options) -> Option<Option<&'r Family>> {
        let Some(name) = &options.join else {
            if options.set_version.is_some() {
                self.option_error(
                    "set_version is for a set that joins a family with a version locator, and \
                     the import joins none"
                        .to_string(),
                );
                return None;
            }
            return Some(None);
        };
        let who = options
            .set
            .as_ref()
            .map_or_else(|| "the import".to_string(), |set| format!("set {set}"));
        let families = self.context.families;
        let Some(family) = families.iter().find(|family| family.name == *name) else {
            let close = closest(name, families.iter().map(|family| &family.name))
                .map_or_else(String::new, |close| format!("; did you mean {close}?"));
            self.option_error(format!(
                "{who} joins family {name}, which no other input defines{close}"
            ));
            return None;
        };
        let mut problems = Vec::new();
        if let Some(own) = &options.family {
            problems.push(format!(
                "the import names family {own} and joins family {name}; give one"
            ));
        }
        if options.set.is_none() {
            problems.push(format!(
                "the import joins family {name}, so it names the set it adds to it"
            ));
        }
        if family.encoding == Encoding::Json {
            problems.push(format!(
                "{who} can't join family {name}: the family is JSON, and an XTCE import is \
                 binary"
            ));
        }
        if family.bit_order == Some(BitOrder::LsbFirst) {
            problems.push(format!(
                "{who} can't join family {name}: the family's bit_order is lsb_first, and XTCE \
                 locations count bits from each byte's most significant"
            ));
        }
        if let Some(alias) = options
            .alias
            .as_ref()
            .filter(|alias| **alias != family.alias)
        {
            problems.push(format!(
                "{who} joins family {name}, whose alias is {}, but the alias option is {}; \
                 leave it out to take the family's",
                locator_text(&family.alias),
                locator_text(alias)
            ));
        }
        match (&family.version, &options.set_version) {
            (Some(_), None) => problems.push(format!(
                "family {name} reads each payload's layout version, so {who}, joining it, \
                 gives set_version"
            )),
            (None, Some(_)) => problems.push(format!(
                "family {name} has no version locator, so {who}, joining it, gives no \
                 set_version"
            )),
            _ => {}
        }
        if problems.is_empty() {
            return Some(Some(family));
        }
        for problem in problems {
            self.option_error(problem);
        }
        None
    }

    /// A problem with the import's options, which no document holds: it's
    /// reported at the import's first root SpaceSystem, which says which
    /// import it is.
    fn option_error(&mut self, message: String) {
        let mut diagnostic = SourceDiagnostic::error(Code::Options.as_str(), message);
        if let Some(root) = self.tree.spaces.first() {
            diagnostic = diagnostic.with_span(root.el.span());
        }
        self.report.push(diagnostic);
    }

    /// The containers a ContainerRefEntry embeds somewhere. They're
    /// structures, not packets, even when they aren't abstract, as the
    /// CCSDS green book's secondary header isn't. A reference that names
    /// nothing is reported where its container is imported.
    ///
    /// Each is mapped to one container that embeds it, for the warning a
    /// container that isn't abstract gets.
    fn embedded(&self) -> BTreeMap<ElId, (usize, &'d str)> {
        let mut embedded = BTreeMap::new();
        for (space, el) in self.tree.items(Kind::Container) {
            let Some(list) = el.child("EntryList") else {
                continue;
            };
            let embedder = (space, el.item_name().unwrap_or_default());
            for entry in list.all("ContainerRefEntry") {
                if let Some(reference) = entry.attr("containerRef")
                    && let Ok(found) = self.tree.resolve(space, reference.value, Kind::Container)
                {
                    embedded.entry(id(&found.el)).or_insert(embedder);
                }
            }
        }
        embedded
    }

    /// A concrete container as a packet.
    fn packet(&mut self, space: usize, el: El<'d>) -> Option<Packet<'d>> {
        let chain = self.chain(space, el)?;
        let mut entries = Vec::new();
        let mut above = Earlier::default();
        let mut required = conditions::Required::new();
        let mut checks = Vec::new();
        let mut composites = Vec::new();
        let mut complete = true;
        for (container_space, container) in chain {
            // After a failure, the rest are still converted for their own
            // problems, knowing which fields above are missing.
            let Some(part) = self.part(container_space, container, &above) else {
                complete = false;
                self.lose(container_space, container, &mut above.lost);
                continue;
            };
            for (key, requirement) in part.identify {
                let Some(earlier) = required.get_mut(&key) else {
                    required.insert(key, requirement);
                    continue;
                };
                let mut values = earlier.values.clone();
                values.and(&requirement.values);
                if values.is_empty() {
                    self.report.error(
                        Code::Invalid,
                        requirement.span,
                        format!(
                            "this requires {key} to be {}, but a container above requires {}, \
                             so no packet matches",
                            requirement.values.describe(),
                            earlier.values.describe()
                        ),
                    );
                    complete = false;
                } else {
                    *earlier = conditions::Requirement {
                        values,
                        span: requirement.span,
                    };
                }
            }
            entries.extend(part.entries);
            above.fields.extend(part.fields);
            composites.extend(part.composites);
            // A container's size counts from the start of the packet, as
            // its entries' locations do; where the entries above are
            // missing, it can't be worked out.
            if complete
                && self
                    .pad_to(&mut entries, part.encoding.size, false)
                    .is_none()
            {
                complete = false;
            }
            checks.extend(part.encoding.checks);
        }
        // What the criteria along the way require of a field is what its
        // identify key matches, in a form one can. Without a container's
        // criteria, what's required isn't known.
        let mut identify = BTreeMap::new();
        if complete {
            for (key, requirement) in required {
                match requirement.values.matched() {
                    Some(matched) => {
                        identify.insert(key, (matched, requirement.span));
                    }
                    None => {
                        self.report.error(
                            Code::Unsupported,
                            requirement.span,
                            format!(
                                "identification by {key} being {} isn't supported: an MDL \
                                 identify key matches one value, values the criteria list, every \
                                 value but one, or one range",
                                requirement.values.describe()
                            ),
                        );
                        complete = false;
                    }
                }
            }
        }
        if !complete {
            return None;
        }
        self.check_absent_locations(&entries)?;
        self.check_entries(&entries, "packet")?;
        let name = el.item_name()?;
        self.apply_checks(&mut entries, &checks, &format!("container {name}"))?;
        let validity = self.validity(&entries, &above.fields, &format!("container {name}"));
        Some(Packet {
            name: el.item_name()?.to_string(),
            space,
            el,
            entries,
            identify,
            composites,
            time_field: None,
            validity,
        })
    }

    /// When the fields among `entries`, a packet's or an embedded
    /// container's, have no reading, from their parameters'
    /// ValidityConditions (§5), by entry index. `fields` are those
    /// conditions can read; `holder` names the container for a warning.
    /// A condition is imported only where it can be: one MDL can't say
    /// there is a warning, as every one was before MDL had them, so a
    /// document that imported still does.
    fn validity(
        &mut self,
        entries: &[Entry<'d>],
        fields: &Fields<'d>,
        holder: &str,
    ) -> BTreeMap<usize, conditions::Validity> {
        // What a condition reads is always there, but for the field itself.
        let always: BTreeSet<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Field(field) if field.when.is_none() => Some(field.name.as_str()),
                _ => None,
            })
            .collect();
        let mut found = BTreeMap::new();
        for (index, entry) in entries.iter().enumerate() {
            let (key, name, what) = match entry {
                Entry::Field(field) => match &field.key {
                    Some(key) => (key, &field.name, "field"),
                    None => continue,
                },
                Entry::Array(array) => match &array.key {
                    Some(key) => (key, &array.name, "array"),
                    None => continue,
                },
                Entry::Checksum(checksum) => (&checksum.key, &checksum.name, "checksum"),
                _ => continue,
            };
            let Some(condition) = self.validity_condition_of(key) else {
                continue;
            };
            let place = format!("{what} {name} of {holder}");
            let not_a_field = match what {
                "array" => Some("MDL marks a field as having no reading, not an array"),
                "checksum" => Some("a checksum is checked, and has no reading to mark"),
                _ => None,
            };
            if let Some(cause) = not_a_field {
                self.leave_out(key.1, place, condition.span(), cause);
                continue;
            }
            // The field itself first, where its parameter is in the
            // container twice.
            let mut known = Earlier::default();
            for (field_key, field) in fields {
                if field.name == *name {
                    known.fields.insert(0, (field_key.clone(), field.clone()));
                } else if always.contains(field.name.as_str()) {
                    known.fields.push((field_key.clone(), field.clone()));
                }
            }
            // What a condition left out names isn't thereby in a packet.
            let seen = self.seen.clone();
            self.report.trial();
            let validity = self.validity_condition(key.0, condition, &known, name);
            let tried = self.report.tried();
            match tried.iter().find(|d| d.severity == Severity::Error) {
                Some(problem) => {
                    self.seen = seen;
                    let span = problem.span.unwrap_or(condition.span());
                    self.leave_out(key.1, place, span, &problem.message);
                }
                None => {
                    for diagnostic in tried {
                        self.report.push(diagnostic);
                    }
                    if let Some(validity) = validity {
                        found.insert(index, validity);
                    }
                }
            }
        }
        found
    }

    /// The ValidityCondition of the parameter `key` names, if it has one.
    fn validity_condition_of(&self, key: &ParamKey<'d>) -> Option<El<'d>> {
        let parameter = self.tree.resolve(key.0, key.1, Kind::Parameter).ok()?;
        parameter
            .el
            .child("ParameterProperties")?
            .child("ValidityCondition")
    }

    /// Parameter `parameter`'s validity condition left out of `place`, for
    /// `cause`, at `span`.
    fn leave_out(&mut self, parameter: &'d str, place: String, span: Span, cause: &str) {
        let key = (parameter, span, cause.to_string());
        match self.left_out.get_mut(&key) {
            Some((_, more)) => *more += 1,
            None => {
                self.left_out.insert(key, (place, 0));
            }
        }
    }

    /// Each validity condition left out, once for each parameter and
    /// cause, naming the first place and counting the others.
    fn report_left_out(&mut self) {
        for ((parameter, span, cause), (place, more)) in std::mem::take(&mut self.left_out) {
            let others = match more {
                0 => String::new(),
                1 => " and 1 more place".to_string(),
                n => format!(" and {n} more places"),
            };
            self.report.warning(
                Code::Ignored,
                span,
                format!(
                    "{parameter}'s validity condition isn't imported for {place}{others}: {cause}"
                ),
            );
        }
    }

    /// A packet's clock, read from every message, has no `invalid_when`
    /// (`decoding.md` §8): its sentinels stand, and a condition the field's
    /// parameter has is left out of it.
    fn clock_validity(&mut self, packets: &mut [Packet<'d>]) {
        for packet in packets {
            let Some((clock, _)) = &packet.time_field else {
                continue;
            };
            let at = packet
                .entries
                .iter()
                .position(|entry| matches!(entry, Entry::Field(field) if field.name == *clock));
            let Some(at) = at else {
                continue;
            };
            let parameter = match packet.entries.get(at) {
                Some(Entry::Field(field)) => field.key.as_ref().map(|key| key.1),
                _ => None,
            };
            if let (Some(conditions::Validity::When(_, span)), Some(parameter)) =
                (packet.validity.get(&at), parameter)
            {
                let span = *span;
                let name = packet.el.item_name().unwrap_or_default();
                let place = format!("field {clock} of container {name}");
                let cause = format!(
                    "{clock} is the packet's event time, which says it has no reading only by its \
                     own values"
                );
                self.leave_out(parameter, place, span, &cause);
                packet.validity.remove(&at);
            }
        }
    }

    /// The container and those it inherits from, root first.
    fn chain(&mut self, space: usize, el: El<'d>) -> Option<Vec<(usize, El<'d>)>> {
        let mut chain = vec![(space, el)];
        let mut seen = BTreeSet::from([id(&el)]);
        let (mut at_space, mut at) = (space, el);
        while let Some(base) = at.child("BaseContainer") {
            let reference = base.required("containerRef", self.report)?;
            let found = match self
                .tree
                .resolve(at_space, reference.value, Kind::Container)
            {
                Ok(found) => found,
                Err(unresolved) => {
                    self.report
                        .error(unresolved.code, reference.span, unresolved.message);
                    return None;
                }
            };
            if !seen.insert(id(&found.el)) {
                self.report.error(
                    Code::Invalid,
                    reference.span,
                    format!(
                        "container {} inherits from itself",
                        found.el.item_name().unwrap_or_default()
                    ),
                );
                return None;
            }
            chain.push((found.space, found.el));
            (at_space, at) = (found.space, found.el);
        }
        chain.reverse();
        Some(chain)
    }

    /// What a container adds, given what the containers above it give.
    /// That's the same wherever the container is inherited, so the part
    /// is kept.
    fn part(&mut self, space: usize, el: El<'d>, above: &Earlier<'d>) -> Option<Part<'d>> {
        if let Some(part) = self.parts.get(&id(&el)) {
            return part.clone();
        }
        let part = self.convert_part(space, el, above);
        self.parts.insert(id(&el), part.clone());
        part
    }

    /// The parameters a container that couldn't be imported names in its
    /// own entries, which would have been fields. An embedded container's
    /// parameters never are, so they aren't counted; an array parameter
    /// isn't either, and is, a comparison on one failing anyway.
    fn lose(&self, space: usize, el: El<'d>, lost: &mut Lost<'d>) {
        let Some(list) = el.child("EntryList") else {
            return;
        };
        for entry in list.all("ParameterRefEntry") {
            if let Some(reference) = entry.attr("parameterRef")
                && let Ok(found) = self.tree.resolve(space, reference.value, Kind::Parameter)
                && let Some(name) = found.el.item_name()
            {
                lost.insert((found.space, name));
            }
        }
    }

    fn convert_part(&mut self, space: usize, el: El<'d>, above: &Earlier<'d>) -> Option<Part<'d>> {
        el.check(&CONTAINER, self.report);
        let encoding = self.container_encoding(space, el, false)?;
        let identify = match el.child("BaseContainer") {
            Some(base) => self.restriction(space, base, above)?,
            None => conditions::Required::new(),
        };
        let Some(list) = el.child("EntryList") else {
            self.report.error(
                Code::Invalid,
                el.span(),
                "a SequenceContainer has an EntryList",
            );
            return None;
        };
        // The composites its entries add are its own, whether or not they
        // all convert.
        let start = self.composites.len();
        let converted = self.entries(space, list, above.clone());
        let composites = self.composites.split_off(start);
        let (entries, fields) = converted?;
        Some(Part {
            entries,
            fields,
            identify,
            encoding,
            composites,
        })
    }

    /// Within one MDL container (a packet or a struct type): each
    /// parameter or member mapped at most once, counting the struct
    /// entries' types as MDL does, and no two entries with one name.
    fn check_entries(&mut self, entries: &[Entry<'d>], container: &str) -> Option<()> {
        let mut by_key: BTreeMap<ParamKey<'d>, Span> = BTreeMap::new();
        let mut by_name: BTreeMap<String, Span> = BTreeMap::new();
        let mut complete = true;
        for entry in entries {
            let Some(span) = entry.span() else {
                continue;
            };
            let mut twice = false;
            for key in self.mapped_keys(entry) {
                match by_key.get(&key) {
                    Some(first) if *first == span => {}
                    Some(first) => {
                        let message = format!(
                            "{} is in this {container} twice, and MDL maps a param from one \
                             entry per packet",
                            self.describe(&key)
                        );
                        self.report
                            .duplicate(Code::Unsupported, span, *first, message);
                        twice = true;
                    }
                    None => {
                        by_key.insert(key, span);
                    }
                }
            }
            // A parameter in twice has its name twice too; one report does.
            if twice {
                complete = false;
                continue;
            }
            if let Some(name) = entry.name() {
                if let Some(first) = by_name.get(name) {
                    self.report.duplicate(
                        Code::Name,
                        span,
                        *first,
                        format!("two entries of this {container} are named {name}"),
                    );
                    complete = false;
                } else {
                    by_name.insert(name.to_string(), span);
                }
            }
        }
        complete.then_some(())
    }

    /// The parameters an entry maps, as MDL counts them for one packet: a
    /// field's, a scalar array's, and those of a struct entry's type. An
    /// array of structs maps nothing itself; its type's fields are
    /// counted in the type.
    fn mapped_keys(&self, entry: &Entry<'d>) -> Vec<ParamKey<'d>> {
        match entry {
            Entry::Field(field) => field.key.iter().cloned().collect(),
            Entry::Array(array) => match array.element.innermost() {
                Element::Scalar(_) => array.key.iter().cloned().collect(),
                Element::Struct(_) | Element::Array(_) => Vec::new(),
            },
            Entry::Struct(inner) => self
                .structs
                .get(&inner.ty)
                .map(|ty| {
                    ty.entries
                        .iter()
                        .flat_map(|e| self.mapped_keys(e))
                        .collect()
                })
                .unwrap_or_default(),
            // A checksum maps no param.
            Entry::Padding { .. } | Entry::Checksum(_) => Vec::new(),
        }
    }

    /// XTCE doesn't place an absent entry, so the next one follows the
    /// entry before it; MDL starts the next one where the absent entry
    /// would have started. The two differ only for an absent entry at a
    /// fixed location followed by one placed after it. The entries one
    /// XTCE entry becomes (an aggregate's members) come and go together.
    fn check_absent_locations(&mut self, entries: &[Entry<'d>]) -> Option<()> {
        // The XTCE entry of a conditional entry at a fixed location, while
        // its entries go on.
        let mut placed: Option<(Span, &str, Span)> = None;
        for entry in entries {
            let span = entry.span();
            if let Some((first, name, at)) = placed {
                if span == Some(first) {
                    continue;
                }
                if entry.offset().is_none() {
                    self.report.error(
                        Code::Unsupported,
                        at,
                        format!(
                            "{name} is included on a condition at a fixed location, and the next \
                             entry follows it: when {name} is absent, XTCE places the next entry \
                             after the one before {name}, and MDL at {name}'s location; give the \
                             next entry a fixed location too"
                        ),
                    );
                    return None;
                }
            }
            placed = match (span, entry.name(), entry.offset()) {
                (Some(span), Some(name), Some((_, at))) if entry.conditional() => {
                    Some((span, name, at))
                }
                _ => None,
            };
        }
        Some(())
    }

    fn parameter_shape(&mut self, space: usize, el: El<'d>) -> Option<Shape<'d>> {
        if let Some(shape) = self.shapes.get(&id(&el)) {
            return shape.clone();
        }
        el.check(
            &Expect {
                attrs: &["name", "parameterTypeRef", "shortDescription"],
                children: &[
                    "AliasSet",
                    "LongDescription",
                    "ParameterProperties",
                    "AncillaryDataSet",
                ],
                ignored: &["initialValue"],
                text: false,
            },
            self.report,
        );
        let mark = ancillary::mark(el, self.report);
        if let Some(properties) = el.child("ParameterProperties") {
            properties.check(
                &Expect {
                    attrs: &[],
                    children: &["TimeAssociation", "ValidityCondition"],
                    ignored: &[
                        "dataSource",
                        "readOnly",
                        "persistence",
                        "SystemName",
                        "PhysicalAddressSet",
                    ],
                    text: false,
                },
                self.report,
            );
            if conditions::time_association(properties, self.report).is_none() {
                self.shapes.insert(id(&el), None);
                return None;
            }
        }
        let shape = match el.required("parameterTypeRef", self.report) {
            Some(type_ref) => match self
                .tree
                .resolve(space, type_ref.value, Kind::ParameterType)
            {
                Ok(found) => self
                    .types
                    .shape(self.tree, found.space, found.el, self.report),
                Err(unresolved) => {
                    self.report
                        .error(unresolved.code, type_ref.span, unresolved.message);
                    None
                }
            },
            None => None,
        };
        let key = (space, el.item_name().unwrap_or_default(), Vec::new());
        let shape = shape.and_then(|shape| self.with_contexts(&key, shape));
        // MDL.frame makes an aggregate a composite (§4.1); MDL.members
        // orders a composite's members.
        let marked = (mark.frame.map(|(_, span)| span))
            .or_else(|| mark.members.as_ref().map(|(_, span)| *span));
        if let Some(span) = marked {
            match &shape {
                Some(Shape::Scalar(_)) => self.report.error(
                    Code::Invalid,
                    span,
                    format!(
                        "{} isn't an aggregate, so its MDL ancillary data can't make it a \
                         composite",
                        el.describe()
                    ),
                ),
                Some(Shape::Aggregate(..) | Shape::Array(_)) | None => {}
            }
        }
        self.marks.insert(id(&el), mark);
        self.shapes.insert(id(&el), shape.clone());
        shape
    }

    /// A parameter's own MDL ancillary data, read with its shape.
    fn parameter_mark(&self, el: El<'d>) -> Mark {
        self.marks.get(&id(&el)).cloned().unwrap_or_default()
    }

    /// The field name for a parameter or member: the parameter's, members
    /// joined by `_`, made an MDL identifier; and what the document calls
    /// it, where that differs (qualified names included).
    fn field_name(&mut self, key: &ParamKey<'d>, el: El<'d>) -> (String, Option<String>) {
        let (base, shared) = self
            .field_names
            .get(&(key.0, key.1))
            .cloned()
            .unwrap_or_else(|| (identifier(key.1).0, false));
        let mut xtce = key.1.to_string();
        let mut name = base;
        for member in &key.2 {
            xtce.push('_');
            xtce.push_str(member);
            name.push('_');
            name.push_str(&identifier(member).0);
        }
        self.renamed(&Renaming {
            span: el.span(),
            space: key.0,
            what: ("parameter", "field"),
            xtce: &xtce,
            name: &name,
            shared,
        });
        let vendor_name = (name != xtce).then_some(xtce);
        (name, vendor_name)
    }

    /// Reports a name the importer changed: one shared with another item,
    /// or one that isn't an MDL identifier. Names qualified because the
    /// options ask for it aren't reported.
    fn renamed(&mut self, renaming: &Renaming<'_>) {
        let Renaming {
            span,
            space,
            what: (item, becomes),
            xtce,
            name,
            shared,
        } = *renaming;
        let why = if shared {
            format!("another {item} is also named {xtce}")
        } else if identifier(xtce).1 {
            "MDL names are letters, digits and '_'".to_string()
        } else {
            return;
        };
        if name != xtce {
            self.report.warning(
                Code::Renamed,
                span,
                format!(
                    "{item} {}/{xtce} is {becomes} {name}: {why}",
                    self.tree.path(space)
                ),
            );
        }
    }

    /// The catalog name of a parameter or member, registering its param
    /// the first time.
    fn register(
        &mut self,
        key: &ParamKey<'d>,
        el: El<'d>,
        scalar: &Scalar<'d>,
        member_description: Option<(String, Span)>,
    ) -> Option<Option<(String, Span)>> {
        if let Some(name) = self.names.get(key) {
            return Some(name.clone());
        }
        // A count no conversion reads as the instant it means is a raw
        // count, which no param holds (§4.2).
        if scalar
            .time
            .as_ref()
            .is_some_and(|time| time.counted.is_err())
        {
            self.names.insert(key.clone(), None);
            return Some(None);
        }
        let (refer, base) = self.catalog_name(key.0, el)?;
        let Some((mut name, span)) = base else {
            self.names.insert(key.clone(), None);
            return Some(None);
        };
        for member in &key.2 {
            let Some(part) = catalog_part(member) else {
                self.report.error(
                    Code::Name,
                    el.span(),
                    format!("member {member} has no letters or digits for a catalog name"),
                );
                return None;
            };
            name.push('.');
            name.push_str(&part);
        }
        // A reference: the catalog owner defines the param, and fields in
        // several packets may name it. An absolute time's values are
        // instants, which only a time param holds (§4.2).
        if refer {
            self.note_referred(key, &name, span);
            if scalar.time.is_some()
                && let Some(owned) = self
                    .context
                    .catalog
                    .and_then(|catalog| catalog.params.get(&name))
                && owned.ty != ParamType::Time
            {
                let described = self.describe(key);
                let what = verifiers::param_type(owned.ty);
                self.report.warning(
                    Code::Differs,
                    span,
                    format!(
                        "absolute time parameter {described} maps to no param: catalog param \
                         {name} is {what}, and the parameter's values are instants"
                    ),
                );
                self.names.insert(key.clone(), None);
                return Some(None);
            }
            self.names.insert(key.clone(), Some((name.clone(), span)));
            self.scalars.insert(key.clone(), scalar.clone());
            self.referring.insert(key.clone());
            return Some(Some((name, span)));
        }
        if let Some(first) = self.params.get(&name) {
            let first_span = first.el.span();
            let other = self.describe(&first.key);
            let this = self.describe(key);
            self.report.duplicate(
                Code::Name,
                el.span(),
                first_span,
                format!("{this} and {other} both have catalog name {name}"),
            );
            return None;
        }
        let description = if key.2.is_empty() {
            description(el)
        } else {
            member_description
        };
        self.params.insert(
            name.clone(),
            Param {
                key: key.clone(),
                el,
                kind: ParamKind::Scalar(Box::new(scalar.clone())),
                description,
            },
        );
        self.names.insert(key.clone(), Some((name.clone(), span)));
        self.scalars.insert(key.clone(), scalar.clone());
        Some(Some((name, span)))
    }

    /// The catalog name of a composite (§4.1): a referring import's alias,
    /// or the parameter's name, members adding their parts as `register`
    /// adds them. An import that owns its catalog registers the composite's
    /// `vec3` or `quat` param the first time, in its source `frame` and
    /// its members' one unit (`units`, one per member).
    fn register_composite(
        &mut self,
        key: &ParamKey<'d>,
        el: El<'d>,
        ty: &'static str,
        frame: (Frame, Span),
        units: &[Option<(String, Span)>],
        member_description: Option<(String, Span)>,
    ) -> Option<(String, Span)> {
        if let Some(name) = self.names.get(key) {
            return name.clone();
        }
        let (refer, base) = self.catalog_name(key.0, el)?;
        let Some((mut name, span)) = base else {
            self.report.error(
                Code::Invalid,
                frame.1,
                format!(
                    "{} is a composite, which a referring import maps onto the catalog's vec3 \
                     or quat param by its parameter's alias in {}: give parameter {} one",
                    self.describe(key),
                    self.namespaces_text("or"),
                    key.1
                ),
            );
            return None;
        };
        for member in &key.2 {
            let Some(part) = catalog_part(member) else {
                self.report.error(
                    Code::Name,
                    el.span(),
                    format!("member {member} has no letters or digits for a catalog name"),
                );
                return None;
            };
            name.push('.');
            name.push_str(&part);
        }
        if refer {
            self.note_referred(key, &name, span);
            self.names.insert(key.clone(), Some((name.clone(), span)));
            self.referring.insert(key.clone());
            return Some((name, span));
        }
        // An import that owns its catalog gives the param the source's
        // frame and the members' unit, which it can only when they say it.
        let described = self.describe(key);
        let refused = |why: &str| {
            format!(
                "{described} {why}, so an import that owns its catalog can't define its \
                 param: import it referring to a catalog that defines it (§3)"
            )
        };
        if frame.0 == Frame::Geodetic {
            let message = refused(
                "is a composite of GEODETIC positions, whose param is in ECEF or ECI_J2000",
            );
            self.report.error(Code::Unsupported, frame.1, message);
            return None;
        }
        let unit_of = |unit: &Option<(String, Span)>| unit.as_ref().map(|(text, _)| text.clone());
        let first = units.first().and_then(unit_of);
        if units.iter().any(|unit| unit_of(unit) != first) {
            let shown: Vec<String> = units
                .iter()
                .map(|unit| unit_of(unit).unwrap_or_else(|| "no unit".to_string()))
                .collect();
            let message = refused(&format!(
                "is a composite whose members are in different units ({})",
                shown.join(", ")
            ));
            self.report.error(Code::Unsupported, frame.1, message);
            return None;
        }
        if let Some(first) = self.params.get(&name) {
            let first_span = first.el.span();
            let other = self.describe(&first.key);
            let this = self.describe(key);
            self.report.duplicate(
                Code::Name,
                el.span(),
                first_span,
                format!("{this} and {other} both have catalog name {name}"),
            );
            return None;
        }
        let description = if key.2.is_empty() {
            description(el)
        } else {
            member_description
        };
        self.params.insert(
            name.clone(),
            Param {
                key: key.clone(),
                el,
                kind: ParamKind::Vector {
                    ty,
                    frame,
                    unit: units.first().cloned().flatten(),
                },
                description,
            },
        );
        self.names.insert(key.clone(), Some((name.clone(), span)));
        Some((name, span))
    }

    /// A parameter's or meta-command's catalog name: its alias in the
    /// first alias namespace that holds one, else its SpaceSystem path and
    /// name.
    fn base_name(&mut self, space: usize, el: El<'d>) -> Option<(String, Span)> {
        if let Some(alias) = self.catalog_alias(el)? {
            return Some(alias);
        }
        let name = el.item_name()?;
        let mut parts = Vec::new();
        for part in self.tree.names(space).into_iter().chain([name]) {
            match catalog_part(part) {
                Some(part) => parts.push(part),
                None => {
                    self.report.error(
                        Code::Name,
                        el.span(),
                        format!(
                            "{part} has no letters or digits for a catalog name; give the \
                             {} an alias in {}",
                            noun(el),
                            self.namespaces_text("or")
                        ),
                    );
                    return None;
                }
            }
        }
        let span = el.attr("name").map_or(el.span(), |a| a.span);
        Some((parts.join("."), span))
    }

    /// A parameter's or member's catalog name, and whether it's another
    /// input's: the alias of a referring import's item, if it has one, or
    /// of an item with an alias in a refer namespace; else the name the
    /// import defines it under. `None` after reporting why it has none.
    fn catalog_name(&mut self, space: usize, el: El<'d>) -> Option<(bool, Option<(String, Span)>)> {
        if self.catalog == CatalogRole::Refer {
            return Some((true, self.catalog_alias(el)?));
        }
        match self.refer_alias(el)? {
            Some(alias) => Some((true, Some(alias))),
            None => Some((false, Some(self.base_name(space, el)?))),
        }
    }

    /// The name an item's alias in a refer namespace gives it, in the
    /// first that holds one, for an import that defines the rest. An item
    /// the options' aliases name as well is an error at the alias: the
    /// two say different things of it, and the option is the one that can
    /// be taken back.
    fn refer_alias(&mut self, el: El<'d>) -> Option<Option<(String, Span)>> {
        if self.refer_namespaces.is_empty() {
            return Some(None);
        }
        let Some((name, span)) = self.document_aliases(el)?.refers else {
            return Some(None);
        };
        if let Some((given, path)) = self.given.get(&id(&el)).cloned() {
            self.report.error(
                Code::Invalid,
                span,
                format!(
                    "the import's aliases name {} {path} {given}, and its alias here, in a \
                     refer namespace, names {name} in another input's catalog: it's named one \
                     way, so leave it out of the aliases",
                    noun(el)
                ),
            );
            return None;
        }
        Some(Some((name, span)))
    }

    /// Keeps a param an alias in a refer namespace names that the catalog
    /// the import is given lacks, to report once it's known what maps
    /// onto it ([`Self::report_unknown`]). A referring import's names are
    /// validation's to check, as before.
    fn note_referred(&mut self, key: &ParamKey<'d>, name: &str, span: Span) {
        if self.catalog == CatalogRole::Refer {
            return;
        }
        let known = self
            .context
            .catalog
            .is_some_and(|catalog| catalog.params.contains_key(name));
        if !known {
            self.unknown.push((key.clone(), name.to_string(), span));
        }
    }

    /// Reports each param an alias in a refer namespace names that the
    /// catalog the import is given lacks, at the alias. A parameter that
    /// only holds a check maps onto none, as in a referring import, so
    /// its alias names nothing that has to be there.
    fn report_unknown(&mut self, packets: &[Packet<'d>], commands: &[commands::Command<'d>]) {
        let Some(catalog) = self.context.catalog else {
            return;
        };
        let mapped = encoding::mapped_params(packets, &self.structs, commands);
        for (key, name, span) in std::mem::take(&mut self.unknown) {
            if self.checked.contains(&key) && !mapped.contains(&name) {
                continue;
            }
            let message = unknown_referred("param", &name, catalog.params.keys());
            self.report.error(Code::Catalog, span, message);
        }
    }

    /// Whether the catalog the import is given has the command a
    /// meta-command's alias in a refer namespace names; `None` after
    /// reporting one it lacks.
    fn refers_to_command(&mut self, name: &str, span: Span) -> Option<()> {
        // An import with refer namespaces isn't read without a catalog.
        let catalog = self.context.catalog?;
        if catalog.commands.contains_key(name) {
            return Some(());
        }
        let message = unknown_referred("command", name, catalog.commands.keys());
        self.report.error(Code::Catalog, span, message);
        None
    }

    /// An item's catalog name from an alias: the one the options give it,
    /// else its alias in the first alias namespace that holds one, if any
    /// does; `None` after reporting why it can't be read. The value is
    /// taken as written, so a name that isn't a catalog name fails
    /// validation.
    fn catalog_alias(&mut self, el: El<'d>) -> Option<Option<(String, Span)>> {
        let found = self.document_aliases(el)?.names;
        let Some((name, path)) = self.given.get(&id(&el)).cloned() else {
            return Some(found);
        };
        // A stale or contradicting option fails rather than one name being
        // dropped.
        if let Some((written, span)) = found
            && written != name
        {
            self.report.error(
                Code::Invalid,
                span,
                format!(
                    "the import's aliases name {} {path} {name}, and its alias here is {written}",
                    noun(el)
                ),
            );
            return None;
        }
        let span = el.attr("name").map_or(el.span(), |a| a.span);
        Some(Some((name, span)))
    }

    /// The items the options' aliases name, each by its path: a parameter's
    /// or meta-command's, or for an argument, its meta-command's and its
    /// name. Paths compare exactly, so each names one item; `None` after
    /// reporting one that names nothing.
    fn resolve_aliases(&mut self) -> Option<()> {
        let aliases = self.aliases.clone();
        let mut complete = true;
        for (kind, noun, table) in [
            (Kind::Parameter, "parameter", &aliases.parameters),
            (Kind::MetaCommand, "meta-command", &aliases.commands),
        ] {
            for (path, name) in table {
                let found = self
                    .tree
                    .items(kind)
                    .find(|(space, el)| item_path(self.tree, *space, *el).as_deref() == Some(path));
                // An abstract meta-command is no command, so naming one would
                // change nothing; its arguments are keyed there all the same.
                let abstract_command = match found {
                    Some((_, el)) if kind == Kind::MetaCommand => el
                        .attr("abstract")
                        .and_then(|attr| xml::boolean(attr, self.report))
                        .unwrap_or(false),
                    _ => false,
                };
                match found {
                    Some(_) if abstract_command => {
                        self.option_error(format!(
                            "the aliases name meta-command {path}, which is abstract, so no \
                             command; name the meta-command built on it"
                        ));
                        complete = false;
                    }
                    Some((_, el)) => {
                        self.given.insert(id(&el), (name.clone(), path.clone()));
                    }
                    None => {
                        self.option_error(format!(
                            "the aliases name {noun} {path}, which no document has"
                        ));
                        complete = false;
                    }
                }
            }
        }
        for (path, name) in &aliases.arguments {
            let found = path.rsplit_once('/').and_then(|(meta_path, argument)| {
                let (_, meta) = self.tree.items(Kind::MetaCommand).find(|(space, el)| {
                    item_path(self.tree, *space, *el).as_deref() == Some(meta_path)
                })?;
                meta.child("ArgumentList")?
                    .children()
                    .find(|el| el.name() == "Argument" && el.item_name() == Some(argument))
            });
            match found {
                Some(el) => {
                    self.given.insert(id(&el), (name.clone(), path.clone()));
                }
                None => {
                    self.option_error(format!(
                        "the aliases name argument {path}, which no meta-command declares"
                    ));
                    complete = false;
                }
            }
        }
        complete.then_some(())
    }

    /// An item's alias in the first alias namespace that holds one, if
    /// any does; `None` after reporting an item with two in one of them.
    fn document_aliases(&mut self, el: El<'d>) -> Option<Written> {
        let Some(set) = el.child("AliasSet") else {
            return Some(Written::default());
        };
        set.check(
            &Expect {
                attrs: &[],
                children: &["Alias"],
                ignored: &[],
                text: false,
            },
            self.report,
        );
        // Each read namespace's aliases, in the options' order: the refer
        // namespaces, then the alias namespaces.
        let namespaces: Vec<String> = self
            .refer_namespaces
            .iter()
            .chain(&self.namespaces)
            .cloned()
            .collect();
        let refers = self.refer_namespaces.len();
        let mut read: Vec<Vec<xml::Attr<'d>>> = vec![Vec::new(); namespaces.len()];
        let mut others = Vec::new();
        for alias in set.all("Alias") {
            let (Some(namespace), Some(value)) = (
                alias.required("nameSpace", self.report),
                alias.required("alias", self.report),
            ) else {
                continue;
            };
            match namespaces.iter().position(|n| *n == namespace.value) {
                Some(index) => read[index].push(value),
                None if !others.contains(&namespace.value) => others.push(namespace.value),
                None => {}
            }
        }
        if !others.is_empty() {
            self.report.warning(
                Code::Ignored,
                set.span(),
                format!(
                    "aliases in {} aren't imported: the import reads only {}",
                    others.join(", "),
                    namespaces_text(&namespaces, "and")
                ),
            );
        }
        let mut found = Written::default();
        for (index, (namespace, values)) in namespaces.iter().zip(&read).enumerate() {
            match values.as_slice() {
                [] => {}
                [value] => {
                    let alias = Some((value.value.trim().to_string(), value.span));
                    let kept = if index < refers {
                        &mut found.refers
                    } else {
                        &mut found.names
                    };
                    *kept = kept.take().or(alias);
                }
                [_, second, ..] => {
                    self.report.error(
                        Code::Invalid,
                        second.span,
                        format!("a {} has one alias in the {namespace} namespace", noun(el)),
                    );
                    return None;
                }
            }
        }
        Some(found)
    }

    /// The alias namespaces for messages, joined by `conjunction`: `the
    /// MDL namespace`, `the OPS or MDL namespace`, `the OPS and MDL
    /// namespaces`.
    fn namespaces_text(&self, conjunction: &str) -> String {
        namespaces_text(&self.namespaces, conjunction)
    }

    /// The alias namespaces the options give: at least one, each named
    /// once, none empty or with whitespace at an end; `None` after
    /// reporting why not.
    fn check_namespaces(&mut self) -> Option<()> {
        let namespaces = self.namespaces.clone();
        let mut problems = Vec::new();
        if namespaces.is_empty() {
            problems.push(
                "the alias namespaces name none: give at least one, as MDL alone is by default"
                    .to_string(),
            );
        }
        if namespaces.iter().any(|n| n.trim().is_empty()) {
            problems.push("an alias namespace is empty".to_string());
        }
        for namespace in namespaces.iter().filter(|n| !n.trim().is_empty()) {
            if namespace.trim() != namespace.as_str() {
                problems.push(format!(
                    "alias namespace {namespace:?} has whitespace at an end, and namespaces \
                     compare exactly"
                ));
            }
        }
        for (index, namespace) in namespaces.iter().enumerate() {
            if !namespace.trim().is_empty() && namespaces[..index].contains(namespace) {
                problems.push(format!("the alias namespaces name {namespace} twice"));
            }
        }
        let refers = self.refer_namespaces.clone();
        if !refers.is_empty() && self.catalog == CatalogRole::Refer {
            problems.push(
                "the import refers to another input's catalog throughout, so it takes no refer \
                 namespaces: name them among its alias namespaces"
                    .to_string(),
            );
        }
        if refers.iter().any(|n| n.trim().is_empty()) {
            problems.push("a refer namespace is empty".to_string());
        }
        for (index, namespace) in refers.iter().enumerate() {
            if namespace.trim().is_empty() {
                continue;
            }
            if namespace.trim() != namespace.as_str() {
                problems.push(format!(
                    "refer namespace {namespace:?} has whitespace at an end, and namespaces \
                     compare exactly"
                ));
            }
            if refers[..index].contains(namespace) {
                problems.push(format!("the refer namespaces name {namespace} twice"));
            }
            if namespaces.contains(namespace) {
                problems.push(format!(
                    "{namespace} is an alias namespace and a refer namespace: an alias there \
                     names an item the import defines, or another input's, not both"
                ));
            }
        }
        if problems.is_empty() {
            return Some(());
        }
        for problem in problems {
            self.option_error(problem);
        }
        None
    }

    /// A parameter or member for messages: `/Root/Sub/Name.member`.
    fn describe(&self, key: &ParamKey<'d>) -> String {
        let mut text = format!("{}/{}", self.tree.path(key.0), key.1);
        for member in &key.2 {
            text.push('.');
            text.push_str(member);
        }
        text
    }

    /// Packet names: each container's, qualified by its SpaceSystems where
    /// containers in different ones share a name, or always if the
    /// options ask for it.
    fn name_packets(&mut self, packets: &mut [Packet<'d>]) {
        let items: Vec<(&'d str, usize, Span)> = packets
            .iter()
            .map(|p| (p.el.item_name().unwrap_or_default(), p.space, p.el.span()))
            .collect();
        let names = self.unique_names(&items, ("container", "packet"));
        for (packet, name) in packets.iter_mut().zip(names) {
            packet.name = name;
        }
        let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
        for packet in packets.iter() {
            match seen.get(packet.name.as_str()) {
                Some(first) => self.report.duplicate(
                    Code::Name,
                    packet.el.span(),
                    *first,
                    format!("two packets are named {}", packet.name),
                ),
                None => {
                    seen.insert(&packet.name, packet.el.span());
                }
            }
        }
    }

    /// Struct type names, as packets are named; an element type is named
    /// for its field, which is unique already.
    fn name_types(&mut self) {
        let ids: Vec<TypeId<'d>> = self.structs.keys().cloned().collect();
        let containers: Vec<&TypeId<'d>> = ids
            .iter()
            .filter(|id| matches!(id, TypeId::Container(_)))
            .collect();
        let bases: Vec<String> = containers
            .iter()
            .map(|id| {
                self.structs
                    .get(*id)
                    .map(|t| t.base.clone())
                    .unwrap_or_default()
            })
            .collect();
        let items: Vec<(&str, usize, Span)> = containers
            .iter()
            .zip(&bases)
            .filter_map(|(id, base)| {
                self.structs
                    .get(*id)
                    .map(|t| (base.as_str(), t.space, t.span))
            })
            .collect();
        let names = self.unique_names(&items, ("container", "struct type"));
        let mut named: BTreeMap<TypeId<'d>, String> =
            containers.into_iter().cloned().zip(names).collect();
        // An argument's records are named for its meta-command and field,
        // qualified as containers are where meta-commands share a name.
        let records: Vec<(TypeId<'d>, String, usize, Span)> = ids
            .iter()
            .filter(|id| matches!(id, TypeId::Record(_)))
            .filter_map(|id| {
                self.structs
                    .get(id)
                    .map(|t| (id.clone(), t.base.clone(), t.space, t.span))
            })
            .collect();
        let items: Vec<(&str, usize, Span)> = records
            .iter()
            .map(|(_, base, space, span)| (base.as_str(), *space, *span))
            .collect();
        let names = self.unique_names(&items, ("record type", "struct type"));
        for ((id, ..), name) in records.iter().zip(names) {
            named.insert(id.clone(), name);
        }
        for id in &ids {
            if let (TypeId::Element(..), Some(ty)) = (id, self.structs.get(id)) {
                named.insert(id.clone(), ty.base.clone());
            }
        }
        self.separate_records(&mut named);
        let mut seen: BTreeMap<String, Span> = BTreeMap::new();
        for (id, name) in named {
            let Some(ty) = self.structs.get_mut(&id) else {
                continue;
            };
            ty.name = name.clone();
            let span = ty.span;
            match seen.get(&name) {
                Some(first) => self.report.duplicate(
                    Code::Name,
                    span,
                    *first,
                    format!("two struct types are named {name}"),
                ),
                None => {
                    seen.insert(name, span);
                }
            }
        }
    }

    /// A record whose name another struct type has takes its SpaceSystems'
    /// names, then `__` between its meta-command's name and its field's,
    /// until none has it: a telemetry element type, or another command's
    /// record whose names join to the same text.
    fn separate_records(&mut self, named: &mut BTreeMap<TypeId<'d>, String>) {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for name in named.values() {
            *counts.entry(name.clone()).or_default() += 1;
        }
        let records: Vec<TypeId<'d>> = named
            .keys()
            .filter(|id| matches!(id, TypeId::Record(_)))
            .cloned()
            .collect();
        for id in records {
            let (Some(old), Some(ty)) = (named.get(&id).cloned(), self.structs.get(&id)) else {
                continue;
            };
            let (Some((meta, field)), true) = (&ty.record, counts.get(&old) > Some(&1)) else {
                continue;
            };
            let path = identifier(&self.tree.names(ty.space).join("_")).0;
            let candidates = [
                format!("{path}_{meta}_{field}_element"),
                format!("{path}_{meta}__{field}_element"),
            ];
            let free = |name: &String| counts.get(name).copied().unwrap_or(0) == 0;
            let Some(new) = candidates.into_iter().find(free) else {
                continue;
            };
            let span = ty.span;
            if let Some(count) = counts.get_mut(&old) {
                *count -= 1;
            }
            counts.insert(new.clone(), 1);
            self.report.warning(
                Code::Renamed,
                span,
                format!("record type {old} is struct type {new}: another struct type is also named {old}"),
            );
            named.insert(id, new);
        }
    }

    /// MDL names for items (their XTCE name, SpaceSystem and span), each
    /// qualified as the options and any shared names ask; changes are
    /// reported.
    fn unique_names(&mut self, items: &[(&str, usize, Span)], what: (&str, &str)) -> Vec<String> {
        let always = self.naming == Naming::Qualified;
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, (name, _, _)) in items.iter().enumerate() {
            groups.entry(identifier(name).0).or_default().push(index);
        }
        let mut names = vec![String::new(); items.len()];
        for indices in groups.values() {
            let group: Vec<(&str, Vec<&str>)> = indices
                .iter()
                .map(|&i| (items[i].0, self.tree.names(items[i].1)))
                .collect();
            let shared = indices.len() > 1 && !always;
            for (&index, name) in indices.iter().zip(qualified(&group, always)) {
                let (xtce, space, span) = items[index];
                self.renamed(&Renaming {
                    span,
                    space,
                    what,
                    xtce,
                    name: &name,
                    shared,
                });
                names[index] = name;
            }
        }
        names
    }

    /// Parameters no packet holds, when every packet imported; after an
    /// error, which packets hold what isn't known.
    fn report_unused(&mut self) {
        if self.report.has_errors() {
            return;
        }
        for (space, el) in self.tree.items(Kind::Parameter) {
            let Some(name) = el.item_name() else {
                continue;
            };
            if !self.seen.contains(&(space, name)) {
                self.report.warning(
                    Code::Ignored,
                    el.span(),
                    format!(
                        "parameter {}/{name} is in no packet, so it isn't imported",
                        self.tree.path(space)
                    ),
                );
            }
        }
    }

    /// Little-endian when every number wider than a byte is, else
    /// big-endian: a big-endian header ahead of little-endian data makes
    /// the family big-endian, its little-endian values naming their order.
    /// The numbers are those packets read and arguments write; a command's
    /// constants are bit patterns, written in whichever order is theirs.
    fn family_order(&self, packets: &[Packet<'_>], commands: &[commands::Command<'_>]) -> Order {
        let entries = packets
            .iter()
            .flat_map(|packet| &packet.entries)
            .chain(self.structs.values().flat_map(|ty| &ty.entries))
            .chain(commands.iter().flat_map(|command| &command.entries));
        let mut orders = entries
            .filter_map(|entry| match entry {
                Entry::Field(field) if field.value.is_some() => None,
                Entry::Field(field) => field.scalar.order.map(|(order, _)| order),
                Entry::Array(array) => match array.element.innermost() {
                    Element::Scalar(scalar) => scalar.order.map(|(order, _)| order),
                    Element::Struct(_) | Element::Array(_) => None,
                },
                Entry::Checksum(checksum) => checksum.scalar.order.map(|(order, _)| order),
                Entry::Struct(_) | Entry::Padding { .. } => None,
            })
            .peekable();
        if orders.peek().is_some() && orders.all(|order| order == Order::Little) {
            Order::Little
        } else {
            Order::Big
        }
    }
}

/// An item's path, `/Root/Sub/Name`, as the options' aliases name it.
fn item_path(tree: &Tree<'_>, space: usize, el: El<'_>) -> Option<String> {
    Some(format!("{}/{}", tree.path(space), el.item_name()?))
}

/// A locator as the IR writes it, for messages.
fn locator_text(locator: &Locator) -> String {
    serde_json::to_string(locator).unwrap_or_default()
}

/// Namespaces for messages, joined by `conjunction`: `the MDL namespace`,
/// `the OPS or MDL namespace`, `the OPS and MDL namespaces`.
fn namespaces_text(namespaces: &[String], conjunction: &str) -> String {
    let names = match namespaces {
        [] => return "no namespace".to_string(),
        [one] => return format!("the {one} namespace"),
        [init @ .., last] => format!("{} {conjunction} {last}", init.join(", ")),
    };
    if conjunction == "and" {
        format!("the {names} namespaces")
    } else {
        format!("the {names} namespace")
    }
}

/// What an item's AliasSet says of its catalog name, in the namespaces
/// the import reads, each alias with where it's written.
#[derive(Default)]
struct Written {
    /// Its alias in the first refer namespace that holds one: the name
    /// of another input's param or command.
    refers: Option<(String, Span)>,
    /// Its alias in the first alias namespace that holds one.
    names: Option<(String, Span)>,
}

/// The message for an alias in a refer namespace that names nothing in
/// the catalog the import is given, with the closest name it has when one
/// is a few letters off.
fn unknown_referred<'a>(kind: &str, name: &str, known: impl Iterator<Item = &'a String>) -> String {
    let closest = mdl::validate::closest(name, known)
        .map(|closest| format!("; did you mean {closest}?"))
        .unwrap_or_default();
    format!(
        "the alias names {kind} {name}, which the catalog the import is given doesn't have: an \
         alias in a refer namespace names a {kind} of an input read before this one{closest}"
    )
}

/// What an element is, for messages.
fn noun(el: El<'_>) -> &'static str {
    match el.name() {
        "MetaCommand" => "meta-command",
        "Argument" => "argument",
        _ => "parameter",
    }
}

/// A name the importer may have changed, for reporting: where the item is,
/// what kind of item it is and what it becomes (`("container",
/// "packet")`), its XTCE name, its MDL name, and whether another item
/// shares its name.
#[derive(Clone, Copy)]
struct Renaming<'a> {
    span: Span,
    space: usize,
    what: (&'a str, &'a str),
    xtce: &'a str,
    name: &'a str,
    shared: bool,
}

/// Every parameter's field name: its own, or qualified by its SpaceSystems
/// when parameters in different ones share it (or always, if the options
/// ask), so a field's name is the same in every packet that holds it.
fn field_names<'d>(tree: &Tree<'d>, naming: Naming) -> BTreeMap<(usize, &'d str), (String, bool)> {
    let always = naming == Naming::Qualified;
    let mut groups: BTreeMap<String, Vec<(usize, &'d str)>> = BTreeMap::new();
    for (space, el) in tree.items(Kind::Parameter) {
        if let Some(name) = el.item_name() {
            groups
                .entry(identifier(name).0)
                .or_default()
                .push((space, name));
        }
    }
    let mut out = BTreeMap::new();
    for members in groups.values() {
        let items: Vec<(&str, Vec<&str>)> = members
            .iter()
            .map(|(space, name)| (*name, tree.names(*space)))
            .collect();
        let shared = members.len() > 1 && !always;
        for (key, name) in members.iter().zip(qualified(&items, always)) {
            out.insert(*key, (name, shared));
        }
    }
    out
}
