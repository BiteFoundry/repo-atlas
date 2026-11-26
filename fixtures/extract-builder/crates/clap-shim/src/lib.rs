//! The names of clap's builder API (`Command`, `ArgMatches`), parsing the words by hand.

/// A command and the subcommands it takes.
pub struct Command {
    name: String,
    aliases: Vec<String>,
    subs: Vec<Command>,
}

impl Command {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            aliases: Vec::new(),
            subs: Vec::new(),
        }
    }

    pub fn name(mut self, name: &str) -> Self {
        self.name = name.into();
        self
    }

    pub fn about(self, _: &str) -> Self {
        self
    }

    pub fn alias(mut self, alias: &str) -> Self {
        self.aliases.push(alias.into());
        self
    }

    pub fn subcommand(mut self, sub: Command) -> Self {
        self.subs.push(sub);
        self
    }

    pub fn subcommands(mut self, subs: impl IntoIterator<Item = Command>) -> Self {
        self.subs.extend(subs);
        self
    }

    /// The words after the program name.
    pub fn get_matches_from(&self, words: &[String]) -> ArgMatches {
        let Some((first, rest)) = words.split_first() else {
            return ArgMatches::default();
        };
        match self
            .subs
            .iter()
            .find(|s| s.name == *first || s.aliases.contains(first))
        {
            Some(s) => ArgMatches {
                sub: Some((s.name.clone(), Box::new(s.get_matches_from(rest)))),
                values: Vec::new(),
            },
            None => ArgMatches {
                sub: None,
                values: words.to_vec(),
            },
        }
    }
}

/// What the words gave: the subcommand picked, or the values.
#[derive(Default)]
pub struct ArgMatches {
    sub: Option<(String, Box<ArgMatches>)>,
    values: Vec<String>,
}

impl ArgMatches {
    pub fn subcommand(&self) -> Option<(&str, &ArgMatches)> {
        self.sub.as_ref().map(|(n, m)| (n.as_str(), &**m))
    }

    pub fn subcommand_name(&self) -> Option<&str> {
        self.subcommand().map(|(n, _)| n)
    }

    pub fn subcommand_matches(&self, name: &str) -> Option<&ArgMatches> {
        self.subcommand().filter(|(n, _)| *n == name).map(|(_, m)| m)
    }

    pub fn value(&self, i: usize) -> Option<&str> {
        self.values.get(i).map(String::as_str)
    }
}
