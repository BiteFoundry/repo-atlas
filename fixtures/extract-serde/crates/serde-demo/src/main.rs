//! Fixed case for functions a `#[serde(...)]` attribute names: the derived code calls them.
mod note;

use note::Note;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Reply {
    #[serde(skip_serializing_if = "is_zero", default = "start")]
    pub count: u32,
    #[serde(with = "stamp")]
    pub at: u64,
    #[serde(skip_serializing_if = "Note::is_blank", default)]
    pub note: Note,
    /// std's function: nothing in the workspace
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tags: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub enum Event {
    Opened {
        #[serde(deserialize_with = "note::lenient")]
        note: Note,
    },
    Closed,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn start() -> u32 {
    1
}

/// named by no attribute: stays among the unreached
fn unused() -> u32 {
    2
}

mod stamp {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(*v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        u64::deserialize(d)
    }
}

fn main() {
    let r = Reply {
        count: 0,
        at: 5,
        note: Note::default(),
        tags: Vec::new(),
    };
    let e = Event::Closed;
    println!("{} {} {}", r.count, r.at, matches!(e, Event::Closed));
}
