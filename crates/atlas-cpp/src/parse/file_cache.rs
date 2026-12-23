//! What the walks of a translation unit ask libclang for again and again, asked once: the files
//! by libclang's unique ID ([`FileId`]), their bytes, and the standard names of entities.
use super::{FileId, Scope};
use atlas_model::fx::FxHashMap;
use clang::{Entity, source::File};
use std::cell::RefCell;
use std::path::Path;

/// What each file of a unit is shown as (`None`: outside the repository, or not wanted), worked
/// out once per file: a lookup by [`File::get_id`] does not make the file's path.
#[derive(Default)]
pub(crate) struct FileCache(FxHashMap<FileId, Option<String>>);

impl FileCache {
    /// `file` as `show` shows its path.
    pub(crate) fn get(
        &mut self,
        file: File,
        show: impl FnOnce(&Path) -> Option<String>,
    ) -> Option<&str> {
        (self.0.entry(file.get_id()))
            .or_insert_with(|| show(&file.get_path()))
            .as_deref()
    }

    /// The file an entity is written in (where a macro is used), as [`Scope::shown`] shows it.
    pub(crate) fn shown(&mut self, scope: &Scope, e: &Entity) -> Option<&str> {
        let file = e.get_location()?.get_expansion_location().file?;
        self.get(file, |p| scope.shown(p))
    }
}

thread_local! {
    /// the bytes of the files [`with_file_id`] read, until the parser that read them is dropped
    static BYTES: RefCell<FxHashMap<FileId, Option<Vec<u8>>>> = RefCell::default();
}

pub(crate) fn clear_ids() {
    BYTES.take();
}

/// `f` on the bytes of a file of the unit, read once per parser: its path is made only then.
pub(crate) fn with_file_id<T>(file: File, f: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    BYTES.with_borrow_mut(|b| {
        let bytes = (b.entry(file.get_id())).or_insert_with(|| std::fs::read(file.get_path()).ok());
        f(bytes.as_ref()?)
    })
}

/// [`with_file_id`], through the scope's overlay when it has one: the overlay's file has the
/// unique ID of the one it stands in for.
pub(crate) fn with_unit_file<T>(
    scope: &Scope,
    file: File,
    f: impl FnOnce(&[u8]) -> Option<T>,
) -> Option<T> {
    match scope.overlay {
        None => with_file_id(file, f),
        Some(_) => crate::indirect::with_file(scope.resolve_disk_path(&file.get_path()), f),
    }
}

/// The standard names of a unit's entities ([`crate::indirect::std_name`]) and the standard
/// classes of its class declarations ([`crate::indirect::std_class`]): an entity is unique
/// within its unit.
#[derive(Default)]
pub(crate) struct TuCache<'tu> {
    std_names: FxHashMap<Entity<'tu>, Option<String>>,
    std_classes: FxHashMap<Entity<'tu>, Option<String>>,
    /// a class type's declaration → [`super::dtors`]'s `owned_class` of the type
    pub(super) owned: FxHashMap<Entity<'tu>, Vec<Entity<'tu>>>,
    /// [`super::dtors`]'s buffer of a body's nodes, each with its parent; empty between bodies
    pub(super) nodes: Vec<(Entity<'tu>, Entity<'tu>)>,
}

impl<'tu> TuCache<'tu> {
    pub(crate) fn std_name(&mut self, e: Entity<'tu>) -> Option<&str> {
        (self.std_names.entry(e))
            .or_insert_with(|| crate::indirect::std_name(&e))
            .as_deref()
    }

    pub(crate) fn std_class(&mut self, t: clang::Type<'tu>) -> Option<&str> {
        let d = crate::indirect::record_of(t)?;
        (self.std_classes.entry(d))
            .or_insert_with(|| crate::indirect::std_record(d))
            .as_deref()
    }
}
