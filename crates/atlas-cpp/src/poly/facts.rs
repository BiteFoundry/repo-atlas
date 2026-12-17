use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Slot {
    Local(String),
    Field(String),
    Param(String, usize),
    Return(String),
    Written(String, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    Slot(Slot),
    Concrete(String),
    Ret {
        usr: String,
        dynamic: bool,
        // The call's static class, when no code outside the repository derives from it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        class: Option<String>,
    },
    Out {
        usr: String,
        index: usize,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dynamic: bool,
    },
    Written {
        usr: String,
        index: usize,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dynamic: bool,
    },
    Either(Box<Origin>, Box<Origin>),
    // `dynamic_cast<D*>(value)`: those of the value's classes that are `D` or derive from it.
    Cast(Box<Origin>, String),
    Empty,
    OpenEntry,
    Top,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) struct Flow(pub(super) Slot, pub(super) Origin);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub(super) flows: Vec<Flow>,
    #[serde(default)]
    // Empty owner denotes a namespace-scope initializer in this TU.
    pub(crate) makers: HashMap<String, BTreeSet<String>>,
    #[serde(default)]
    // Functions called by namespace-scope initializers or constructor attributes in this TU.
    pub(crate) init_calls: BTreeSet<String>,
    #[serde(default)]
    pub(crate) contains: HashMap<String, BTreeSet<String>>,
    #[serde(default)]
    pub(super) bindings: HashMap<String, Vec<Flow>>,
    pub(super) bases: HashMap<String, Vec<String>>,
    // Direct bases inherited `virtual`: one shared subobject however many paths reach it.
    #[serde(default)]
    pub(super) virtual_bases: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub(super) specs: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) static_locals: BTreeSet<String>,
    pub(crate) methods: HashMap<String, Method>,
}

impl Facts {
    pub(crate) fn made_in(&self, owner: &str) -> impl Iterator<Item = &String> {
        self.makers.get(owner).into_iter().flatten()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(crate) fn shrink(&mut self) {
        self.flows.shrink_to_fit();
        self.makers.shrink_to_fit();
        self.contains.shrink_to_fit();
        self.bindings.shrink_to_fit();
        self.bases.shrink_to_fit();
        self.virtual_bases.shrink_to_fit();
        self.specs.shrink_to_fit();
        self.methods.shrink_to_fit();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Method {
    pub(crate) class: String,
    pub(super) pure: bool,
}
