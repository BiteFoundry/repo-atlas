use super::jobs::node_crates;
use super::{App, Cur, Focus, Helpers, Middle, Mode, Scroll};
use atlas_engine::{Engine, SearchIndex};
use atlas_model::Atlas;
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::sync::Arc;

impl<'a> App<'a> {
    pub fn new(atlas: &'a Atlas) -> Result<Self, String> {
        Self::start(atlas, None::<fn(&Arc<Engine<'a>>) -> Helpers<'a>>)
    }

    /// As [`App::new`], with helpers (see [`crate::helpers`]) made from the engine as soon as it
    /// is: the history's verdicts are made there from then on, and the first snapshot's search index
    /// as soon as that snapshot is, while the rest of the app and the first screen are made here. A
    /// search or the history that comes before them waits for them.
    pub fn with_helpers(
        atlas: &'a Atlas,
        helpers: impl FnOnce(&Arc<Engine<'a>>) -> Helpers<'a>,
    ) -> Result<Self, String> {
        Self::start(atlas, Some(helpers))
    }

    fn start(
        atlas: &'a Atlas,
        helpers: Option<impl FnOnce(&Arc<Engine<'a>>) -> Helpers<'a>>,
    ) -> Result<Self, String> {
        let engine = Arc::new(Engine::new(atlas).map_err(|e| format!("policy 정규식: {e}"))?);
        let helpers = helpers.map(|make| make(&engine));
        let head = engine.history().len() - 1;
        // as the web viewer opens: the latest commit compared with the one before it
        let (diff_on, base) = (head > 0, head.saturating_sub(1));
        let cur = Cur::new(&engine, diff_on, base, head);
        let view = match &cur {
            Cur::Plain(v) => v,
            Cur::Compare { merged, .. } => &merged.view,
        };
        if view.snapshot.commands.is_empty() {
            return Err("커맨드가 없는 데이터".into());
        }
        // the search index (hundreds of milliseconds on a large atlas) and the history's verdicts
        // are made by the helpers from here, or else after the first screen while no key waits
        // (see `App::idle`)
        let indexing = (helpers.as_ref()).is_some_and(|h| {
            h.index
                .send((0, SearchIndex::empty(&view.snapshot)))
                .is_ok()
        });
        let stats = view.reach_counts();
        let crate_names = atlas
            .crates
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        let (node_crate, crate_count) = node_crates(view);
        let mut app = Self {
            node_crate,
            crate_count,
            atlas,
            engine,
            worker: None,
            helpers,
            views: 0,
            indexing: Cell::new(indexing),
            pending: None,
            requests: 0,
            marks: None,
            crate_names,
            lang: atlas.repo.lang(),
            diff_on,
            base,
            head,
            cur,
            verdicts: OnceCell::new(),
            middle: if diff_on {
                Middle::Impact
            } else {
                Middle::Tree
            },
            impact: Scroll::default(),
            status: None,
            stats,
            focus: Focus::Commands,
            mode: Mode::Normal,
            filter: String::new(),
            cmd: 0,
            cmds: Scroll::default(),
            open: HashMap::new(),
            rows: Vec::new(),
            rows_cut: false,
            tree: Scroll::default(),
            inspected: "",
            detail: Scroll::default(),
            page: 10,
            summary: None,
            chart_mark: None,
        };
        app.select_start();
        Ok(app)
    }

    fn select_start(&mut self) {
        let start = self.atlas.ui.as_ref().and_then(|u| u.start.as_ref());
        let c0 = start
            .and_then(|s| s.command.as_deref())
            .and_then(|id| self.command_index(id))
            .unwrap_or(0);
        self.set_command(c0);
        let f0 = start
            .and_then(|s| s.function.as_deref())
            .and_then(|id| self.view().snapshot.functions.get_key_value(id))
            .map(|(&k, _)| k);
        if let Some(id) = f0 {
            self.reveal(c0, id);
        }
        self.cmds.cursor = self
            .visible_commands()
            .iter()
            .position(|&i| i == c0)
            .unwrap_or(0);
        self.cmds.follow = true;
    }
}
