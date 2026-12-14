//! One later build's files converted for a 1.14d host or client: the entry point that gathers
//! what each table's rules need from the other tables.

use std::collections::{HashMap, HashSet};

use crate::animdata::fit_animdata;
use crate::fit::{Facts, Profile, fit_table, host_layout, later_item_types, needs, row_names};
use crate::properties::StatFacts;
use crate::report::{Finding, Refusal, Report};
use crate::rules::Rules;
use crate::strings::{StringTables, fit_strings};
use crate::table::TextTable;

/// The later build's text tables as shipped, by table name (`weapons`): the bytes of
/// `weapons.txt`, or `None` when the build lacks the table.
pub type Source<'s> = dyn FnMut(&str) -> Option<Vec<u8>> + 's;

/// Converts the files of one later build by `rules` under one [`Profile`]. Tables are fitted
/// once; a refused table stays refused. Everything the rules changed is kept in one
/// [`Report`].
#[derive(Debug)]
pub struct Converter<'r> {
    rules: &'r Rules,
    profile: Profile,
    fitted: HashMap<String, Result<TextTable, Refusal>>,
    host: HashMap<String, TextTable>,
    item_types: Option<HashSet<Vec<u8>>>,
    stats: Option<StatFacts>,
    report: Report,
}

impl<'r> Converter<'r> {
    /// A converter for the data of `build`. A build `rules` were not checked against is
    /// refused, unless `allow_unverified`: the rules then apply and the report notes it. Every
    /// rule whose key the data lacks still refuses its table.
    pub fn new(
        rules: &'r Rules,
        profile: Profile,
        build: u32,
        allow_unverified: bool,
    ) -> Result<Self, Refusal> {
        let mut report = Report::default();
        if !rules.builds.contains(&build) {
            if !allow_unverified {
                return Err(Refusal::UnverifiedBuild {
                    build,
                    verified: rules.builds.to_vec(),
                });
            }
            let verified: Vec<String> = rules.builds.iter().map(u32::to_string).collect();
            report.note(
                Finding::UnverifiedBuild,
                "",
                "",
                "",
                format!("build {build}, checked against {}", verified.join(", ")),
            );
        }
        Ok(Self {
            rules,
            profile,
            fitted: HashMap::new(),
            host: HashMap::new(),
            item_types: None,
            stats: None,
            report,
        })
    }

    pub fn rules(&self) -> &'r Rules {
        self.rules
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// What the rules changed so far.
    pub fn report(&self) -> &Report {
        &self.report
    }

    /// The report, for notes the caller adds about where it read the files.
    pub fn report_mut(&mut self) -> &mut Report {
        &mut self.report
    }

    /// Table `name` fitted by the rules, with the later build's column names. A table the
    /// build lacks comes from the rules when they build it ([`Rules::classic_table`]); `None`
    /// when neither has it. `source` also supplies the other tables the rules need.
    pub fn table(
        &mut self,
        name: &str,
        source: &mut Source<'_>,
    ) -> Result<Option<TextTable>, Refusal> {
        if let Some(fitted) = self.fitted.get(name) {
            return fitted.clone().map(Some);
        }
        let fitted = match source(name) {
            Some(bytes) => self.fit(name, &bytes, source)?,
            None => match self.rules.classic_table(name) {
                Some(table) => {
                    self.report.note(Finding::ClassicTable, name, "", "", "");
                    Ok(TextTable::parse(&table.text()))
                }
                None => return Ok(None),
            },
        };
        self.fitted.insert(name.to_owned(), fitted.clone());
        fitted.map(Some)
    }

    /// Table `name` as [`Converter::table`] fits it, in the host's column layout
    /// ([`host_layout`]).
    pub fn host_table(
        &mut self,
        name: &str,
        source: &mut Source<'_>,
    ) -> Result<Option<TextTable>, Refusal> {
        if let Some(table) = self.host.get(name) {
            return Ok(Some(table.clone()));
        }
        let Some(mut table) = self.table(name, source)? else {
            return Ok(None);
        };
        host_layout(name, &mut table, self.rules, &mut self.report)?;
        self.host.insert(name.to_owned(), table.clone());
        Ok(Some(table))
    }

    /// The animation data, fitted in place.
    pub fn animdata(&mut self, bytes: &mut Vec<u8>) -> Result<(), Refusal> {
        fit_animdata(bytes, self.rules, self.profile, &mut self.report)
    }

    /// The three classic string tables, built from the later build's string files.
    pub fn strings(&mut self, files: &[(&str, &[u8])]) -> Result<StringTables, Refusal> {
        fit_strings(files, self.rules, &mut self.report)
    }

    /// Fit `bytes` as table `name`, gathering the facts its rules need first. The outer error
    /// is a table the facts come from that was refused.
    fn fit(
        &mut self,
        name: &str,
        bytes: &[u8],
        source: &mut Source<'_>,
    ) -> Result<Result<TextTable, Refusal>, Refusal> {
        let needed = needs(name, self.rules);
        if needed.later_item_types && self.item_types.is_none() {
            let itemtypes = TextTable::parse(&source("itemtypes").unwrap_or_default());
            self.item_types = Some(later_item_types(&itemtypes, self.rules));
        }
        if needed.stats && self.stats.is_none() {
            let stats = self.needed(name, "itemstatcost", source)?;
            let properties = self.needed(name, "properties", source)?;
            self.stats = Some(StatFacts::new(&stats, &properties, self.rules));
        }
        let mut names = Vec::new();
        for table in needed.names {
            let fitted = self.needed(name, table, source)?;
            names.push((table, row_names(table, &fitted)));
        }
        let facts = Facts {
            later_item_types: self.item_types.as_ref().filter(|_| needed.later_item_types),
            stats: self.stats.as_ref().filter(|_| needed.stats),
            names: names.iter().map(|(table, names)| (*table, names)).collect(),
        };
        let mut table = TextTable::parse(bytes);
        Ok(fit_table(
            name,
            &mut table,
            self.rules,
            self.profile,
            &facts,
            &mut self.report,
        )
        .map(|()| table))
    }

    /// The fitted table `table`, which fitting `name` needs.
    fn needed(
        &mut self,
        name: &str,
        table: &str,
        source: &mut Source<'_>,
    ) -> Result<TextTable, Refusal> {
        self.table(table, source)?.ok_or_else(|| {
            Refusal::MissingKeys(vec![format!("{name}: the data has no {table} table")])
        })
    }
}
