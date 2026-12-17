//! Build files (`spec/build-files.md`): a project's definition inputs in
//! one file, each with its own import options, so one build can import
//! several XTCE systems as families of their own.
//!
//! ```toml
//! [[input]]
//! path    = "catalog"
//! catalog = "owner"
//!
//! [[input]]
//! path   = "vendors/demosat.xml"
//! family = "demosat"
//! alias  = { kind = "fixed", value = "DemoSat" }
//!
//! [[input]]
//! path    = "ops/demosat.toml"
//! overlay = true
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::Context;
use mdl::ir::{Locator, Scalar};
use serde::Deserialize;

/// The name morphc looks for when given no inputs, and leaves out when it
/// walks a directory of definitions.
pub const NAME: &str = "morphc.toml";

/// The format version this morphc reads.
const VERSION: i64 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    /// The format's version, 1 when left out: checked before the file is
    /// read as this struct, so only its place among the keys matters here.
    #[serde(rename = "version")]
    _version: Option<i64>,
    input: Vec<Entry>,
}

/// One `[[input]]`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: PathBuf,
    family: Option<String>,
    join: Option<String>,
    set: Option<String>,
    set_version: Option<Scalar>,
    alias: Option<Locator>,
    naming: Option<crate::Naming>,
    alias_namespaces: Option<Vec<String>>,
    refer_namespaces: Option<Vec<String>>,
    time_parameter: Option<String>,
    departures: Option<Vec<String>>,
    aliases: Option<AliasTables>,
    catalog: Option<Catalog>,
    overlay: Option<bool>,
}

/// An input's `aliases`: catalog names by item path, one table per kind.
#[derive(Debug, Default, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table of parameters, commands and arguments, each from path to name"
)]
struct AliasTables {
    #[serde(default)]
    parameters: BTreeMap<String, String>,
    #[serde(default)]
    commands: BTreeMap<String, String>,
    #[serde(default)]
    arguments: BTreeMap<String, String>,
}

/// What an input is to the build's catalog.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Catalog {
    /// Its definitions are the names every other input maps onto.
    Owner,
}

/// One input of a build file.
#[derive(Debug)]
pub struct Input {
    /// Its path, joined to the directory the build file really lives in.
    pub path: PathBuf,
    /// Its XTCE documents' import options.
    pub options: mdl_xtce::Options,
    /// Whether it gives any, which only XTCE documents can use.
    pub has_options: bool,
    /// Whether it owns the build's catalog (`catalog = "owner"`).
    pub owner: bool,
    /// Whether its files are overlays (`overlay = true`), laid on the
    /// merged definitions rather than read as some.
    pub overlay: bool,
}

/// A build file that can't be read as one, with where in its text, for
/// morphc to report as it reports definitions.
#[derive(Debug)]
pub struct Invalid {
    pub file: PathBuf,
    pub text: String,
    pub message: String,
    pub span: Option<Range<usize>>,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{} isn't a build file: {}",
            self.file.display(),
            self.message
        )
    }
}

impl std::error::Error for Invalid {}

/// The inputs `path` lists, in order. Relative paths are taken from the
/// directory the file really lives in, so a link to a build file reads the
/// same inputs as the file.
pub fn read(path: &Path) -> anyhow::Result<Vec<Input>> {
    if path.is_dir() {
        anyhow::bail!(
            "{} is a directory; -c takes a build file ({} in it, say)",
            path.display(),
            path.join(NAME).display()
        );
    }
    let text =
        fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))?;
    let invalid = |message: String, span: Option<Range<usize>>| Invalid {
        file: path.to_path_buf(),
        text: text.clone(),
        message,
        span,
    };
    // The version first, so a newer format is named as one rather than
    // refused key by key.
    let table: toml::Table =
        toml::from_str(&text).map_err(|err| invalid(err.message().to_string(), err.span()))?;
    match table.get("version") {
        None => {}
        Some(toml::Value::Integer(VERSION)) => {}
        Some(toml::Value::Integer(version)) => {
            return Err(invalid(
                format!("build file format {version}; this morphc reads format {VERSION}"),
                None,
            )
            .into());
        }
        Some(_) => {
            return Err(invalid("version is an integer, 1".to_string(), None).into());
        }
    }
    let file: File =
        toml::from_str(&text).map_err(|err| invalid(err.message().to_string(), err.span()))?;
    if file.input.is_empty() {
        return Err(invalid("it lists no inputs".to_string(), None).into());
    }
    let real = fs::canonicalize(path).with_context(|| format!("can't read {}", path.display()))?;
    let base = real.parent().unwrap_or(Path::new(""));
    let mut inputs = file
        .input
        .into_iter()
        .map(|entry| {
            if entry.path.as_os_str() == "-" {
                return Err(invalid(
                    "its inputs are files and directories, not stdin".to_string(),
                    None,
                )
                .into());
            }
            let shown = entry.path.display().to_string();
            let has_options = entry.family.is_some()
                || entry.join.is_some()
                || entry.set.is_some()
                || entry.set_version.is_some()
                || entry.alias.is_some()
                || entry.naming.is_some()
                || entry.alias_namespaces.is_some()
                || entry.refer_namespaces.is_some()
                || entry.time_parameter.is_some()
                || entry.departures.is_some()
                || entry.aliases.is_some();
            let problem = overlay_problem(&entry, has_options)
                .or_else(|| join_problem(&entry))
                .or_else(|| namespaces_problem(&entry))
                .or_else(|| refer_namespaces_problem(&entry))
                .or_else(|| time_parameter_problem(&entry))
                .or_else(|| departures_problem(&entry))
                .or_else(|| aliases_problem(&entry));
            if let Some(problem) = problem {
                return Err(invalid(format!("input {shown} {problem}"), None).into());
            }
            let mut options = mdl_xtce::Options::new();
            if let Some(family) = entry.family {
                options = options.with_family(family);
            }
            if let Some(family) = entry.join {
                options = options.with_join(family);
            }
            if let Some(set) = entry.set {
                options = options.with_set(set);
            }
            if let Some(version) = entry.set_version {
                options = options.with_set_version(version);
            }
            if let Some(alias) = entry.alias {
                options = options.with_alias(alias);
            }
            if let Some(naming) = entry.naming {
                options = options.with_naming(naming.xtce());
            }
            if let Some(namespaces) = entry.alias_namespaces {
                options = options.with_alias_namespaces(namespaces);
            }
            if let Some(namespaces) = entry.refer_namespaces {
                options = options.with_refer_namespaces(namespaces);
            }
            if let Some(parameter) = entry.time_parameter {
                options = options.with_time_parameter(parameter);
            }
            if let Some(tables) = &entry.aliases {
                let mut aliases = mdl_xtce::Aliases::new();
                for (path, name) in &tables.parameters {
                    aliases = aliases.with_parameter(path, name);
                }
                for (path, name) in &tables.commands {
                    aliases = aliases.with_command(path, name);
                }
                for (path, name) in &tables.arguments {
                    aliases = aliases.with_argument(path, name);
                }
                options = options.with_aliases(aliases);
            }
            if let Some(departures) = &entry.departures {
                // Every name was read by departures_problem.
                options = options.with_departures(
                    departures
                        .iter()
                        .filter_map(|name| mdl_xtce::Departure::from_name(name)),
                );
            }
            Ok(Input {
                path: base.join(entry.path),
                options,
                has_options,
                owner: entry.catalog.is_some(),
                overlay: entry.overlay == Some(true),
            })
        })
        .collect::<anyhow::Result<Vec<Input>>>()?;
    // Owners close the catalog: the other inputs' XTCE documents map onto
    // its names rather than define their own.
    if inputs.iter().any(|input| input.owner) {
        for input in inputs.iter_mut().filter(|input| !input.owner) {
            input.options.catalog = mdl_xtce::CatalogRole::Refer;
        }
    }
    Ok(inputs)
}

/// Why an input can't be an overlay as written, as the rest of the
/// sentence that names the input: an overlay adds to definitions, so it
/// imports nothing and owns no catalog, and `false` is the default.
fn overlay_problem(entry: &Entry, has_options: bool) -> Option<String> {
    match entry.overlay? {
        false => Some("gives overlay = false, the default; leave it out".to_string()),
        true if has_options => Some(
            "is an overlay and gives import options; an overlay is MDL TOML that adds to the \
             definitions the other inputs read"
                .to_string(),
        ),
        true if entry.catalog.is_some() => Some(
            "is an overlay and owns the catalog; an overlay adds to the definitions, and the \
             catalog's owners define its names"
                .to_string(),
        ),
        true => None,
    }
}

/// Why an input's `join` can't be followed, or `set_version` given, as
/// the rest of the sentence that names the input.
fn join_problem(entry: &Entry) -> Option<String> {
    let Some(family) = &entry.join else {
        return entry.set_version.as_ref().map(|_| {
            "gives set_version, which is for a set that joins a family (join)".to_string()
        });
    };
    if let Some(own) = &entry.family {
        return Some(format!(
            "names family {own} and joins family {family}; give one"
        ));
    }
    if entry.catalog.is_some() {
        return Some(format!(
            "owns the catalog and joins family {family}: the inputs that refer to an owner's \
             catalog are read with it, before any input that joins a family, so an owner \
             can't join one"
        ));
    }
    if entry.set.is_none() {
        return Some(format!(
            "joins family {family}, so it names the set it adds to it (set)"
        ));
    }
    None
}

/// Why an input's `time_parameter` can't be read, as the rest of the
/// sentence that names the input: it names a parameter, by a path or a
/// name, exactly.
fn time_parameter_problem(entry: &Entry) -> Option<String> {
    let parameter = entry.time_parameter.as_ref()?;
    if parameter.trim().is_empty() {
        return Some("gives a time_parameter naming nothing".to_string());
    }
    (parameter.trim() != parameter.as_str()).then(|| {
        format!(
            "gives time_parameter {parameter:?} with whitespace at an end; names compare exactly"
        )
    })
}

/// Why an input's `aliases` can't be read, as the rest of the sentence
/// that names the input.
fn aliases_problem(entry: &Entry) -> Option<String> {
    let tables = entry.aliases.as_ref()?;
    let all = [
        ("parameter", &tables.parameters),
        ("command", &tables.commands),
        ("argument", &tables.arguments),
    ];
    if all.iter().all(|(_, table)| table.is_empty()) {
        return Some("gives aliases naming none; leave it out to name none".to_string());
    }
    for (kind, table) in all {
        for (path, name) in table {
            if path.trim().is_empty() {
                return Some(format!("gives a {kind} alias with no path"));
            }
            if name.trim().is_empty() {
                return Some(format!("gives {kind} {path} an empty alias"));
            }
            if name.trim() != name.as_str() {
                return Some(format!(
                    "gives {kind} {path} the alias {name:?}, with whitespace at an end; names \
                     compare exactly"
                ));
            }
        }
    }
    None
}

/// Why an input's `departures` can't be read, as the rest of the sentence
/// that names the input.
fn departures_problem(entry: &Entry) -> Option<String> {
    let departures = entry.departures.as_ref()?;
    if departures.is_empty() {
        return Some("gives departures naming none; leave it out to accept none".to_string());
    }
    if let Some(unknown) = departures
        .iter()
        .find(|name| mdl_xtce::Departure::from_name(name).is_none())
    {
        let known: Vec<&str> = mdl_xtce::Departure::ALL
            .iter()
            .map(|departure| departure.name())
            .collect();
        return Some(format!(
            "names departure {unknown:?}, which MDL doesn't read; it reads {}",
            known.join(", ")
        ));
    }
    departures
        .iter()
        .enumerate()
        .find(|(index, name)| departures[..*index].contains(name))
        .map(|(_, name)| format!("names departure {name} twice"))
}

/// Why an input's `alias_namespaces` can't be read, as the rest of the
/// sentence that names the input.
fn namespaces_problem(entry: &Entry) -> Option<String> {
    let namespaces = entry.alias_namespaces.as_ref()?;
    if namespaces.is_empty() {
        return Some(
            "gives alias_namespaces naming none; give at least one, or leave it out for MDL alone"
                .to_string(),
        );
    }
    listed_problem(namespaces, "alias")
}

/// Why an input's `refer_namespaces` can't be read or followed, as the
/// rest of the sentence that names the input: they're for an input that
/// owns the catalog, whose other names it defines, and none is also a
/// namespace its own names are read from.
fn refer_namespaces_problem(entry: &Entry) -> Option<String> {
    let namespaces = entry.refer_namespaces.as_ref()?;
    if entry.catalog.is_none() {
        return Some(
            "gives refer_namespaces, which are for an input that owns the catalog (catalog = \
             \"owner\"): an input that owns none maps every alias onto the owners' names where \
             a build has an owner, and defines every name where it has none"
                .to_string(),
        );
    }
    if namespaces.is_empty() {
        return Some("gives refer_namespaces naming none; leave it out to name none".to_string());
    }
    if let Some(problem) = listed_problem(namespaces, "refer") {
        return Some(problem);
    }
    let mdl = ["MDL".to_string()];
    let read = entry.alias_namespaces.as_deref().unwrap_or(&mdl);
    namespaces
        .iter()
        .find(|namespace| read.contains(namespace))
        .map(|namespace| {
            format!(
                "names {namespace} as an alias namespace and a refer namespace; an alias there \
                 names an item the input defines, or another owner's, not both"
            )
        })
}

/// Why a list of `kind` namespaces can't be read: one that's empty, has
/// whitespace at an end, or is there twice.
fn listed_problem(namespaces: &[String], kind: &str) -> Option<String> {
    if namespaces
        .iter()
        .any(|namespace| namespace.trim().is_empty())
    {
        return Some(format!("gives an empty {kind} namespace"));
    }
    if let Some(namespace) = namespaces
        .iter()
        .find(|namespace| namespace.trim() != namespace.as_str())
    {
        return Some(format!(
            "gives {kind} namespace {namespace:?} with whitespace at an end; namespaces \
             compare exactly"
        ));
    }
    namespaces
        .iter()
        .enumerate()
        .find(|(index, namespace)| namespaces[..*index].contains(namespace))
        .map(|(_, namespace)| format!("names {kind} namespace {namespace} twice"))
}
