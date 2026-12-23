use crate::gather::stream::Stored;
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

/// [`Slot`] as a stored result is read ([`Stored`]): the same variants, so that it hashes alike.
#[derive(Hash, Deserialize)]
#[serde(bound(deserialize = "'de: 't"))]
pub enum SlotRef<'t> {
    Local(&'t str),
    Field(&'t str),
    Param(&'t str, usize),
    Return(&'t str),
    Written(&'t str, usize),
}

impl Stored for Slot {
    type Ref<'t> = SlotRef<'t>;

    fn same_as(&self, r: &SlotRef) -> bool {
        match (self, r) {
            (Self::Local(a), SlotRef::Local(b))
            | (Self::Field(a), SlotRef::Field(b))
            | (Self::Return(a), SlotRef::Return(b)) => a == b,
            (Self::Param(a, i), SlotRef::Param(b, j))
            | (Self::Written(a, i), SlotRef::Written(b, j)) => i == j && a == b,
            _ => false,
        }
    }

    fn make(r: SlotRef) -> Self {
        match r {
            SlotRef::Local(s) => Self::Local(s.into()),
            SlotRef::Field(s) => Self::Field(s.into()),
            SlotRef::Param(s, i) => Self::Param(s.into(), i),
            SlotRef::Return(s) => Self::Return(s.into()),
            SlotRef::Written(s, i) => Self::Written(s.into(), i),
        }
    }
}

/// [`Origin`] as a stored result is read, as [`SlotRef`].
#[derive(Hash, Deserialize)]
#[serde(bound(deserialize = "'de: 't"))]
pub enum OriginRef<'t> {
    Slot(SlotRef<'t>),
    Concrete(&'t str),
    Ret {
        usr: &'t str,
        dynamic: bool,
        class: Option<&'t str>,
    },
    Out {
        usr: &'t str,
        index: usize,
        dynamic: bool,
    },
    Written {
        usr: &'t str,
        index: usize,
        dynamic: bool,
    },
    Any(Vec<OriginRef<'t>>),
    Cast(Box<OriginRef<'t>>, &'t str),
    Empty,
    OpenEntry,
    Top,
}

impl Stored for Origin {
    type Ref<'t> = OriginRef<'t>;

    fn same_as(&self, r: &OriginRef) -> bool {
        use OriginRef as R;
        match (self, r) {
            (Self::Slot(a), R::Slot(b)) => a.same_as(b),
            (Self::Concrete(a), R::Concrete(b)) => a == b,
            (
                Self::Ret {
                    usr,
                    dynamic,
                    class,
                },
                R::Ret {
                    usr: u,
                    dynamic: d,
                    class: c,
                },
            ) => usr == u && dynamic == d && class.same_as(c),
            (
                Self::Out {
                    usr,
                    index,
                    dynamic,
                },
                R::Out {
                    usr: u,
                    index: i,
                    dynamic: d,
                },
            )
            | (
                Self::Written {
                    usr,
                    index,
                    dynamic,
                },
                R::Written {
                    usr: u,
                    index: i,
                    dynamic: d,
                },
            ) => usr == u && index == i && dynamic == d,
            (Self::Any(a), R::Any(b)) => a.same_as(b),
            (Self::Cast(a, class), R::Cast(b, c)) => class == c && a.same_as(b),
            (Self::Empty, R::Empty) | (Self::OpenEntry, R::OpenEntry) | (Self::Top, R::Top) => true,
            _ => false,
        }
    }

    fn make(r: OriginRef) -> Self {
        match r {
            OriginRef::Slot(s) => Self::Slot(Slot::make(s)),
            OriginRef::Concrete(s) => Self::Concrete(s.into()),
            OriginRef::Ret {
                usr,
                dynamic,
                class,
            } => Self::Ret {
                usr: usr.into(),
                dynamic,
                class: class.map(Into::into),
            },
            OriginRef::Out {
                usr,
                index,
                dynamic,
            } => Self::Out {
                usr: usr.into(),
                index,
                dynamic,
            },
            OriginRef::Written {
                usr,
                index,
                dynamic,
            } => Self::Written {
                usr: usr.into(),
                index,
                dynamic,
            },
            OriginRef::Any(all) => Self::Any(Stored::make(all)),
            OriginRef::Cast(of, class) => Self::Cast(Box::new(Self::make(*of)), class.into()),
            OriginRef::Empty => Self::Empty,
            OriginRef::OpenEntry => Self::OpenEntry,
            OriginRef::Top => Self::Top,
        }
    }
}

/// [`Flow`] as a stored result is read, as [`SlotRef`].
#[derive(Hash, Deserialize)]
#[serde(bound(deserialize = "'de: 't"))]
pub(crate) struct FlowRef<'t>(SlotRef<'t>, OriginRef<'t>);

impl Stored for Flow {
    type Ref<'t> = FlowRef<'t>;

    fn same_as(&self, r: &FlowRef) -> bool {
        self.0.same_as(&r.0) && self.1.same_as(&r.1)
    }

    fn make(r: FlowRef) -> Self {
        Self(Slot::make(r.0), Origin::make(r.1))
    }
}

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
    pub(crate) bases: FxHashMap<String, Vec<String>>,
    // Direct bases inherited `virtual`: one shared subobject however many paths reach it.
    #[serde(default)]
    pub(crate) virtual_bases: FxHashMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) specs: FxHashMap<String, String>,
    #[serde(default)]
    pub(crate) static_locals: SortedVec<String>,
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
    pub(crate) pure: bool,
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
