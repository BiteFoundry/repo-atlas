//! `#[tool_router]` and `#[tool]` with the names rmcp gives them. They return the item unchanged.
//! `#[derive(Deserialize)]` lets serde's `#[serde(…)]` attributes be written and makes nothing.
use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn tool_router(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

#[proc_macro_attribute]
pub fn tool(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

#[proc_macro_derive(Deserialize, attributes(serde))]
pub fn deserialize(_item: TokenStream) -> TokenStream {
    TokenStream::new()
}
