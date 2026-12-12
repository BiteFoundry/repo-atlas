use std::path::{Component, Path};

/// Stage each indexed file under the workspace root before target ownership is known.
/// A target can load a module via #[path] from outside its package directory.
pub(crate) fn read_workspace(input: &crate::Input) -> Vec<Option<String>> {
    input
        .index
        .documents
        .iter()
        .map(|doc| {
            let local = Path::new(&doc.path)
                .components()
                .all(|c| matches!(c, Component::CurDir | Component::Normal(_)));
            (local && !input.config.excluded(&doc.path))
                .then(|| (input.read)(&doc.path))
                .flatten()
        })
        .collect()
}
