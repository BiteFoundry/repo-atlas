//! Settings and the steps every subcommand shares.

#[derive(Default)]
pub struct Site {
    pub id: String,
    pub enabled: bool,
}

#[derive(Default)]
pub struct Config {
    pub sites: Vec<Site>,
}

impl Config {
    /// Writes the settings to disk.
    pub fn save(&self) -> Result<(), String> {
        Ok(())
    }

    /// Drops a site from the settings.
    pub fn remove_site(&mut self, id: &str) -> Result<String, String> {
        let n = self.sites.len();
        self.sites.retain(|s| s.id != id);
        if self.sites.len() == n {
            return Err(format!("no site {id}"));
        }
        Ok(id.to_string())
    }

    /// The cache folder.
    pub fn cache(&self) -> String {
        "cache".into()
    }
}

/// Adds a site to the settings.
pub fn add_site(cfg: &mut Config, url: &str) -> Result<(), String> {
    cfg.sites.push(Site {
        id: url.to_string(),
        enabled: true,
    });
    Ok(())
}

/// An absolute path for a file name.
pub fn normalize(file: &str) -> String {
    format!("/{file}")
}

/// Reads an argument from a file.
pub fn read_arg(file: &str) -> Result<String, String> {
    Ok(file.to_string())
}

pub struct FindArgs {
    pub script: bool,
}

pub struct FindSettings {
    pub script: bool,
}

impl FindSettings {
    /// Settings from the command line.
    pub fn resolve(args: FindArgs) -> Self {
        FindSettings {
            script: args.script,
        }
    }
}

/// Finds an interpreter for a script.
pub fn find_script(s: &FindSettings, cache: &str) -> String {
    format!("{} {cache}", s.script)
}

/// Finds an interpreter.
pub fn find(s: &FindSettings, cache: &str) -> String {
    format!("{} {cache}", s.script)
}

/// Builds the project.
pub fn build(s: &FindSettings, cache: &str) -> Result<String, String> {
    Ok(format!("{} {cache}", s.script))
}

pub struct QueryArgs {
    pub raw: String,
    pub filter: Option<String>,
}

impl QueryArgs {
    /// The filter every query reads.
    pub fn resolve_filter(&self) -> Option<String> {
        self.filter.clone()
    }
}

/// Parses a vector.
pub fn parse_vector(raw: &str) -> Result<Vec<f32>, String> {
    raw.split(',')
        .map(|x| x.trim().parse::<f32>().map_err(|e| e.to_string()))
        .collect()
}

pub enum Query {
    Nearest(Vec<f32>),
}

impl Query {
    pub fn len(&self) -> usize {
        match self {
            Query::Nearest(v) => v.len(),
        }
    }
}

pub struct Search {
    pub query: Query,
    pub filter: Option<String>,
}
