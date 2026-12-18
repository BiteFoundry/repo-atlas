use super::*;

impl Collect<'_> {
    /// A call to a function outside the repository: a thread's constructor, a standard
    /// object's method (assignment, condition variable, container), or a free function.
    pub(super) fn outside_call(&mut self, k: &NamedCall, owner: Option<Owner>) {
        let (c, r) = (&k.c, &k.r);
        let kind = k.kind;
        let class = r.get_semantic_parent().map(origin);
        let std_class_name = class.as_ref().and_then(std_name);
        if kind == EntityKind::Constructor {
            let Some(owner) = owner else { return };
            if matches!(std_class_name.as_deref(), Some("thread" | "jthread"))
                && !r.is_copy_constructor()
                && !r.is_move_constructor()
                && let Some(a) = k.args.first()
            {
                self.spawn(owner, *a, &k.args[1..], SiteKind::Spawn, c, None);
            }
            return;
        }
        if kind == EntityKind::Method || kind == EntityKind::FunctionTemplate && k.obj.is_some() {
            self.outside_method(k, owner);
            return;
        }
        let Some(owner) = owner else { return };
        self.outside_free_call(k, owner);
    }

    fn outside_method(&mut self, k: &NamedCall, owner: Option<Owner>) {
        let (c, name) = (&k.c, k.name.as_str());
        if name == "operator=" {
            if let (Some(l), Some(v)) = (k.obj, k.args.first()) {
                self.assign(l, *v);
            }
            return;
        }
        let Some(obj) = k.obj else { return };
        if let Some(a) = atomic(obj) {
            // `a.store(f)`, `a.exchange(f)`; a compare-exchange stores `desired` or, failing,
            // loads the value into `expected`
            let stores = match (name, k.args.as_slice()) {
                ("store" | "exchange", [v, ..]) => vec![(a, *v)],
                ("compare_exchange_weak" | "compare_exchange_strong", [expected, desired, ..]) => {
                    vec![(a, *desired), (*expected, a)]
                }
                _ => Vec::new(),
            };
            for (to, from) in stores {
                let from = self.eval(from);
                for t in self.lhs(to) {
                    self.flow(t, from.clone(), None, None);
                }
            }
            return;
        }
        let ot = obj.get_type();
        let oclass = ot.and_then(std_class);
        if matches!(
            oclass.as_deref(),
            Some("condition_variable" | "condition_variable_any")
        ) {
            self.cv_op(name, obj);
            return;
        }
        if oclass.as_deref().is_some_and(|n| CONTAINERS.contains(&n)) {
            self.container_op(owner, name, obj, &k.args, c);
        }
        // a function handed to an outside library's object (CLI11 `callback(f)`, httplib
        // `Get(path, f)`) is kept there: no edge, and not counted, since the CLI and HTTP
        // adapters (C2-3, C2-4) make such functions commands
    }

    /// A free function outside the repository called in a function: pthread and C11 condition
    /// variables and threads, `std::async`, and functions handed to an outside function.
    fn outside_free_call(&mut self, k: &NamedCall, owner: Owner) {
        let (name, args) = (k.name.as_str(), &k.args);
        match name {
            "pthread_cond_signal" | "pthread_cond_broadcast" | "cnd_signal" | "cnd_broadcast" => {
                if let Some(a) = args.first()
                    && let Some((key, own)) = self.place(*a)
                    && let Some(fs) = self.fs.as_mut()
                {
                    fs.q.notify.push(Cv { key, own });
                }
                return;
            }
            "pthread_cond_wait" | "pthread_cond_timedwait" | "cnd_wait" | "cnd_timedwait" => {
                if let Some(a) = args.first()
                    && let Some((key, own)) = self.place(*a)
                    && let Some(fs) = self.fs.as_mut()
                {
                    fs.q.wait.push(Cv { key, own });
                }
                return;
            }
            _ => {}
        }
        let std = std_name(&k.o);
        if let Some(made @ ("make_shared" | "make_unique" | "allocate_shared")) = std.as_deref() {
            self.factory_call(k, owner, made);
            return;
        }
        if std.as_deref() == Some("async") {
            self.async_call(k, owner);
            return;
        }
        self.callback(k, owner, std.as_deref());
    }

    fn factory_call(&mut self, k: &NamedCall, owner: Owner, made: &str) {
        let (c, args, at) = (&k.c, &k.args, k.at);
        if let Some(record) = c
            .get_type()
            .and_then(|t| t.get_template_argument_types())
            .and_then(|t| t.into_iter().next().flatten())
            .and_then(record_of)
            && self.in_repo(&record)
        {
            if made == "make_unique" {
                self.possible_spawn(Some(&owner), args, c, origin(record));
            }
            // `allocate_shared` takes the allocator first
            let args = &args[usize::from(made == "allocate_shared")..];
            let record = origin(record);
            let ctor = record
                .get_definition()
                .unwrap_or(record)
                .get_children()
                .into_iter()
                .find(|x| {
                    x.get_kind() == EntityKind::Constructor
                        && !x.is_copy_constructor()
                        && !x.is_move_constructor()
                        && x.get_arguments().is_some_and(|p| p.len() == args.len())
                });
            if let Some(ctor) = ctor {
                let call = NamedCall {
                    c: *c,
                    r: ctor,
                    o: origin(ctor),
                    kind: EntityKind::Constructor,
                    name: ctor.get_name().unwrap_or_default(),
                    obj: None,
                    args: args.to_vec(),
                    at,
                };
                self.repo_call(&call, Some(owner));
            }
        }
    }

    fn async_call(&mut self, k: &NamedCall, owner: Owner) {
        let (c, args) = (&k.c, &k.args);
        // `std::async(policy, f, …)`: only `deferred` runs on this thread, at `get()`
        let mut rest = args.as_slice();
        let mut deferred = false;
        if let Some(p) = rest.first()
            && p.get_type()
                .is_some_and(|t| t.get_display_name().contains("launch"))
        {
            let toks = tokens(p);
            deferred = toks.iter().any(|t| t == "deferred") && !toks.iter().any(|t| t == "async");
            rest = &rest[1..];
        }
        if let Some(a) = rest.first() {
            let kind = if deferred {
                SiteKind::Call
            } else {
                SiteKind::Spawn
            };
            self.spawn(owner, *a, &rest[1..], kind, c, None);
        }
    }

    fn callback(&mut self, k: &NamedCall, owner: Owner, std: Option<&str>) {
        let (c, at, name, args) = (&k.c, k.at, k.name.as_str(), &k.args);
        // passing a value on, comparing, swapping, pairing or finding it calls nothing
        if std.is_some_and(|n| {
            PASS.contains(&n)
                || matches!(
                    n,
                    "swap"
                        | "exchange"
                        | "addressof"
                        | "make_pair"
                        | "make_tuple"
                        | "make_shared"
                        | "make_unique"
                        | "allocate_shared"
                        | "forward_as_tuple"
                        | "tie"
                        | "find"
                        | "count"
                )
        }) || name.starts_with("operator")
            || NOT_CALLBACK.contains(&name)
        {
            return;
        }
        let called = Self::callback_positions(std, name, args.len());
        let mut fns = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let at = called.as_ref().map(|c| c.contains(&i));
            if at == Some(false) {
                continue;
            }
            let any = at == Some(true) && a.get_type().is_some_and(callable);
            fns.extend(self.eval(*a).into_iter().filter(|v| {
                matches!(v, Val::Fn { .. })
                    || any && matches!(v, Val::Slot(_) | Val::Member { .. } | Val::Ret { .. })
            }));
        }
        if fns.is_empty() {
            return;
        }
        if KEEP_OUTSIDE.contains(&name) {
            let line = format!("{}:{} {}", owner.file, at.line, written(c));
            self.out.outside.push(line);
            return;
        }
        let owner = self.intern_owner(owner);
        self.out.sites.push(Site {
            owner,
            at,
            kind: SiteKind::Call,
            from: fns,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            moved: Vec::new(),
            constructor: None,
            lambda: false,
            inline_timer: false,
            elem: None,
            name: called.is_none().then(|| name.to_string()),
            callback: called.is_none(),
            args: Vec::new(),
            what: written(c),
        });
    }

    // a function handed to a function outside: called there, before it returns. The argument
    // a known function calls takes any callable value (a variable, a field, a return value).
    fn callback_positions(
        std: Option<&str>,
        name: &str,
        len: usize,
    ) -> Option<std::ops::RangeInclusive<usize>> {
        let last = len.saturating_sub(1);
        match (std, name) {
            (Some("invoke" | "invoke_r"), _) => Some(0..=0),
            (Some("lower_bound" | "upper_bound" | "equal_range" | "binary_search"), _) => {
                Some(3..=3)
            }
            (
                Some(
                    "sort" | "stable_sort" | "partial_sort" | "nth_element" | "min_element"
                    | "max_element" | "minmax_element" | "for_each" | "count_if" | "find_if"
                    | "find_if_not" | "all_of" | "any_of" | "none_of" | "remove_if"
                    | "remove_copy_if" | "copy_if" | "partition" | "stable_partition" | "unique"
                    | "transform",
                ),
                _,
            ) => Some(last..=last),
            (None, "qsort" | "qsort_s") => Some(3..=3),
            (None, "qsort_r") => Some(3..=4),
            (None, "bsearch") => Some(4..=4),
            _ => None,
        }
    }
}
