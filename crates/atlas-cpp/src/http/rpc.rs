use super::{FnRef, Reader, Request, Rpc};
use crate::parse::origin;
use clang::{Entity, EntityKind};

impl Reader<'_> {
    pub(super) fn rpc_call(&mut self, c: &Entity, r: &Entity, from: &Option<FnRef>, name: &str) {
        if name.starts_with("Request") && self.async_request(c, r, from) {
            return;
        }
        self.stub_call(c, r, from);
    }

    /// Methods of a class that override a method of a gRPC generated service class (a class with
    /// a static `service_full_name()`): its sync `Service` or a `WithCallbackMethod_X` template.
    /// Overrides of the client's `StubInterface` (test doubles) are not service methods.
    pub(super) fn class(&mut self, c: Entity) {
        for m in c.get_children() {
            if m.get_kind() == EntityKind::Method {
                self.rpc(m);
            }
        }
    }

    pub(super) fn rpc(&mut self, m: Entity) {
        if m.get_kind() != EntityKind::Method {
            return;
        }
        // an out-of-class definition is read where the class declares it
        if m.get_semantic_parent() != m.get_lexical_parent() {
            return;
        }
        let Some(over) = m.get_overridden_methods() else {
            return;
        };
        let service = over.iter().find_map(|o| {
            let p = origin(origin(*o).get_semantic_parent()?);
            let name = p.get_name()?;
            if name.contains("Stub") {
                return None;
            }
            let outer = p.get_semantic_parent()?;
            let generated = outer.get_children().iter().any(|x| {
                x.get_kind() == EntityKind::Method
                    && x.get_name().as_deref() == Some("service_full_name")
            });
            generated.then(|| outer.get_name()).flatten()
        });
        let Some(service) = service else { return };
        let def = m.get_definition().unwrap_or(m);
        let (Some(reg), Some(method)) = (self.loc(&def), self.fn_ref(&m)) else {
            return;
        };
        let name = m.get_name().unwrap_or_default();
        let rpc = Rpc {
            method,
            service,
            name,
            reg,
        };
        if !self.out.rpcs.contains(&rpc) {
            self.out.rpcs.push(rpc);
        }
    }

    /// `service->RequestX(&ctx, &req, &responder, cq, cq, tag)` of a generated async service
    /// (`WithAsyncMethod_X` in a class with `service_full_name()`, C3-5): the function that asks
    /// for the call is where it is served (a call object's `Proceed`), so it is the command's root.
    fn async_request(&mut self, c: &Entity, r: &Entity, from: &Option<FnRef>) -> bool {
        if r.get_kind() != EntityKind::Method {
            return false;
        }
        let Some(p) = r.get_semantic_parent().map(origin) else {
            return false;
        };
        let Some(method) = p
            .get_name()
            .and_then(|n| n.strip_prefix("WithAsyncMethod_").map(str::to_string))
        else {
            return false;
        };
        if r.get_name().as_deref() != Some(&format!("Request{method}")) {
            return false;
        }
        let Some(outer) = p.get_semantic_parent() else {
            return false;
        };
        let generated = outer.get_children().iter().any(|x| {
            x.get_kind() == EntityKind::Method
                && x.get_name().as_deref() == Some("service_full_name")
        });
        let (Some(service), Some(from), Some(reg)) = (outer.get_name(), from.clone(), self.loc(c))
        else {
            return false;
        };
        if !generated {
            return false;
        }
        let rpc = Rpc {
            method: from,
            service,
            name: method,
            reg,
        };
        if !self.out.rpcs.contains(&rpc) {
            self.out.rpcs.push(rpc);
        }
        true
    }

    /// A call of a generated gRPC client's method (`StubInterface`, `Stub` in a class with
    /// `service_full_name()`): a request to `Service.Method`.
    fn stub_call(&mut self, c: &Entity, r: &Entity, from: &Option<FnRef>) {
        if r.get_kind() != EntityKind::Method {
            return;
        }
        let Some(p) = r.get_semantic_parent() else {
            return;
        };
        if !p
            .get_name()
            .is_some_and(|n| n == "StubInterface" || n == "Stub")
        {
            return;
        }
        let Some(outer) = p.get_semantic_parent() else {
            return;
        };
        let generated = outer.get_children().iter().any(|x| {
            x.get_kind() == EntityKind::Method
                && x.get_name().as_deref() == Some("service_full_name")
        });
        if !generated {
            return;
        }
        let (Some(service), Some(name)) = (outer.get_name(), r.get_name()) else {
            return;
        };
        let name = name
            .strip_prefix("PrepareAsync")
            .or_else(|| name.strip_prefix("Async"))
            .unwrap_or(&name)
            .to_string();
        if let (Some(from), Some(at)) = (from.clone(), self.loc(c)) {
            self.out.requests.push(Request {
                from,
                verb: "gRPC".into(),
                target: format!("{service}.{name}"),
                at,
            });
        }
    }
}
