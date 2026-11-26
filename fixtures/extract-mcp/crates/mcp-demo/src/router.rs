//! Tools in the rmcp style: `#[tool]` methods of a `#[tool_router]` impl.
use mcp_macros::{tool, tool_router};

#[derive(Default)]
pub struct Counter {
    n: u32,
}

#[tool_router]
impl Counter {
    #[tool(description = "Adds one to the counter. Returns the new value.")]
    pub fn increment(&mut self) -> u32 {
        self.n += 1;
        self.n
    }

    /// Reads the counter. Never changes it.
    #[tool(name = "get_value")]
    pub fn get(&self) -> u32 {
        self.n
    }

    /// Not a tool: it has no `#[tool]` attribute.
    pub fn reset(&mut self) {
        self.n = 0;
    }
}
