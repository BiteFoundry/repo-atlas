//! Stand-ins for the rmcp types a router made by hand uses (`Tool`, `ToolRoute`, `ToolRouter`,
//! `ToolBase`, `AsyncTool`, `SyncTool`, `CallToolHandlerExt`), with rmcp's names and argument
//! order. They keep what they are given and run nothing.
#![allow(dead_code)]
use std::borrow::Cow;

pub struct Tool {
    pub name: Cow<'static, str>,
    pub description: Option<Cow<'static, str>>,
    pub input_schema: String,
}

impl Tool {
    pub fn new(
        name: impl Into<Cow<'static, str>>,
        description: impl Into<Cow<'static, str>>,
        input_schema: String,
    ) -> Self {
        Self {
            name: name.into(),
            description: Some(description.into()),
            input_schema,
        }
    }
}

pub type Call<S> = Box<dyn Fn(&S, &str) -> String>;

pub struct ToolRoute<S> {
    pub attr: Tool,
    pub call: Call<S>,
}

impl<S: 'static> ToolRoute<S> {
    pub fn new(attr: Tool, call: fn(&S, &str) -> String) -> Self {
        Self {
            attr,
            call: Box::new(call),
        }
    }

    pub fn new_dyn(attr: Tool, call: impl Fn(&S, &str) -> String + 'static) -> Self {
        Self {
            attr,
            call: Box::new(call),
        }
    }
}

pub trait IntoToolRoute<S> {
    fn into_tool_route(self) -> ToolRoute<S>;
}

impl<S> IntoToolRoute<S> for ToolRoute<S> {
    fn into_tool_route(self) -> ToolRoute<S> {
        self
    }
}

impl<S: 'static, F: Fn(&S, &str) -> String + 'static> IntoToolRoute<S> for (Tool, F) {
    fn into_tool_route(self) -> ToolRoute<S> {
        ToolRoute::new_dyn(self.0, self.1)
    }
}

pub struct WithToolAttr<S> {
    pub attr: Tool,
    pub call: Call<S>,
}

impl<S> WithToolAttr<S> {
    pub fn description(mut self, description: &'static str) -> Self {
        self.attr.description = Some(description.into());
        self
    }
}

impl<S> IntoToolRoute<S> for WithToolAttr<S> {
    fn into_tool_route(self) -> ToolRoute<S> {
        ToolRoute {
            attr: self.attr,
            call: self.call,
        }
    }
}

pub trait CallToolHandlerExt<S>: Sized {
    fn name(self, name: &'static str) -> WithToolAttr<S>;
}

impl<S: 'static, F: Fn(&S, &str) -> String + 'static> CallToolHandlerExt<S> for F {
    fn name(self, name: &'static str) -> WithToolAttr<S> {
        WithToolAttr {
            attr: Tool {
                name: name.into(),
                description: None,
                input_schema: String::new(),
            },
            call: Box::new(self),
        }
    }
}

pub trait ToolBase {
    fn name() -> Cow<'static, str>;
    fn description() -> Option<Cow<'static, str>> {
        None
    }
}

#[allow(async_fn_in_trait)]
pub trait AsyncTool<S>: ToolBase {
    async fn invoke(service: &S, param: &str) -> String;
}

pub trait SyncTool<S>: ToolBase {
    fn invoke(service: &S, param: &str) -> String;
}

pub struct ToolRouter<S> {
    pub routes: Vec<ToolRoute<S>>,
    /// the tools registered by their type
    pub typed: Vec<Cow<'static, str>>,
}

impl<S> ToolRouter<S> {
    pub fn new() -> Self {
        Self {
            routes: Vec::new(),
            typed: Vec::new(),
        }
    }

    pub fn with_route(mut self, route: impl IntoToolRoute<S>) -> Self {
        self.add_route(route.into_tool_route());
        self
    }

    pub fn add_route(&mut self, route: ToolRoute<S>) {
        self.routes.push(route);
    }

    pub fn with_async_tool<T: AsyncTool<S>>(mut self) -> Self {
        self.typed.push(T::name());
        self
    }

    pub fn with_sync_tool<T: SyncTool<S>>(mut self) -> Self {
        self.typed.push(T::name());
        self
    }
}
