//! The first fields of a data file, read without the rest of it.
use crate::schema::Repo;
use serde::de::{Deserializer, Error, IgnoredAny, MapAccess, Visitor};
use std::fs::File;
use std::io::{self, BufReader};
use std::path::Path;

/// What stands before the base of a data file.
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderFields {
    pub repo: Repo,
    /// `noCode`. None also when it comes after `base`, where a built file does not have it.
    pub no_code: Option<bool>,
}

/// The `repo` of the data file at `path`. What comes after it is not looked at.
pub fn read_repo_only(path: &Path) -> io::Result<Repo> {
    read(path, true).map(|fields| fields.repo)
}

/// The fields before `base`. What comes after is not looked at, unless `repo` does.
pub fn read_header_fields(path: &Path) -> io::Result<HeaderFields> {
    read(path, false)
}

fn read(path: &Path, repo_only: bool) -> io::Result<HeaderFields> {
    #[cfg(feature = "binary")]
    if crate::binary::is_abin(path) {
        let header = crate::binary::BinaryAtlas::open(path)?.read_header()?;
        return Ok(HeaderFields {
            repo: header.repo,
            no_code: header.no_code,
        });
    }
    let mut fields = Fields {
        repo_only,
        ..Fields::default()
    };
    let input = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let read = serde_json::Deserializer::from_reader(input).deserialize_map(&mut fields);
    if !fields.done {
        read?;
    }
    let missing = || serde_json::Error::missing_field("repo");
    Ok(HeaderFields {
        repo: fields.repo.ok_or_else(missing)?,
        no_code: fields.no_code,
    })
}

#[derive(Default)]
struct Fields {
    repo_only: bool,
    repo: Option<Repo>,
    no_code: Option<bool>,
    /// The read was stopped: an `Ok` would have serde_json go on to the end and check it.
    done: bool,
}

impl<'de> Visitor<'de> for &mut Fields {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("atlas-data")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut at_base = false;
        while let Some(key) = map.next_key::<String>()? {
            at_base |= key == "base";
            match key.as_str() {
                "repo" => self.repo = Some(map.next_value()?),
                "noCode" if !self.repo_only && !at_base => self.no_code = map.next_value()?,
                "base" if self.repo.is_some() => {}
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            if self.repo.is_some() && (self.repo_only || at_base) {
                self.done = true;
                return Err(A::Error::custom("stopped"));
            }
        }
        Ok(())
    }
}
