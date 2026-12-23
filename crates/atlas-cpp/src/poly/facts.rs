use crate::sorted_vec::SortedVec;
use atlas_model::fx::FxHashMap;
use indexmap::IndexSet;
use serde::{Deserialize, Serialize};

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
        #[serde(default)]
        class: Option<String>,
    },
    Out {
        usr: String,
        index: usize,
        #[serde(default)]
        dynamic: bool,
    },
    Written {
        usr: String,
        index: usize,
        #[serde(default)]
        dynamic: bool,
    },
    /// Any one of these, made by [`Origin::any`]: a flat list, whatever number of elements an
    /// initializer has.
    Any(Vec<Origin>),
    // `dynamic_cast<D*>(value)`: those of the value's classes that are `D` or derive from it.
    Cast(Box<Origin>, String),
    Empty,
    OpenEntry,
    Top,
}

impl Origin {
    /// Any one of `items`, each kept once in the order they first come: `Top` when one is, the
    /// item itself when it is alone.
    pub fn any(items: impl IntoIterator<Item = Self>) -> Self {
        let mut all = IndexSet::new();
        for item in items {
            match item {
                Self::Top => return Self::Top,
                Self::Empty => {}
                // its items were flattened, and neither `Top` nor `Empty`, when it was made
                Self::Any(nested) => all.extend(nested),
                one => {
                    all.insert(one);
                }
            }
        }
        match all.len() {
            0 | 1 => all.pop().unwrap_or(Self::Empty),
            _ => Self::Any(all.into_iter().collect()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Flow(pub(super) Slot, pub(super) Origin);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub(crate) flows: Vec<Flow>,
    #[serde(default)]
    // Empty owner denotes a namespace-scope initializer in this TU.
    pub(crate) makers: FxHashMap<String, SortedVec<String>>,
    #[serde(default)]
    // Functions called by namespace-scope initializers or constructor attributes in this TU.
    pub(crate) init_calls: SortedVec<String>,
    #[serde(default)]
    pub(crate) contains: FxHashMap<String, SortedVec<String>>,
    #[serde(default)]
    pub(crate) bindings: FxHashMap<String, Vec<Flow>>,
    pub(super) bases: FxHashMap<String, Vec<String>>,
    // Direct bases inherited `virtual`: one shared subobject however many paths reach it.
    #[serde(default)]
    pub(super) virtual_bases: FxHashMap<String, Vec<String>>,
    #[serde(default)]
    pub(super) specs: FxHashMap<String, String>,
    #[serde(default)]
    pub(super) static_locals: SortedVec<String>,
    pub(crate) methods: FxHashMap<String, Method>,
}

impl Facts {
    pub(crate) fn made_in(&self, owner: &str) -> impl Iterator<Item = &String> {
        self.makers.get(owner).into_iter().flatten()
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

#[test]
fn any_is_flat_and_keeps_each_origin_once() {
    let slot = |i: usize| Origin::Slot(Slot::Local(format!("v{i}")));
    let (a, b) = (slot(0), slot(1));
    assert_eq!(Origin::any([]), Origin::Empty);
    assert_eq!(Origin::any([Origin::Empty, a.clone(), a.clone()]), a);
    let nested = Origin::any([b.clone(), a.clone()]);
    assert_eq!(
        Origin::any([a.clone(), nested, Origin::Empty]),
        Origin::Any(vec![a.clone(), b])
    );
    assert_eq!(Origin::any([a, Origin::Top]), Origin::Top);
    // more slots than a value holds classes: they may all hold one class
    assert!(matches!(Origin::any((0..65).map(slot)), Origin::Any(v) if v.len() == 65));
}
