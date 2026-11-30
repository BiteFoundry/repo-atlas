//! Minimal clap derive shim so the fixture stays std-only and offline.
use proc_macro::TokenStream;

#[proc_macro_derive(Parser, attributes(command, arg))]
pub fn parser(_: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro_derive(Subcommand, attributes(command, arg))]
pub fn subcommand(_: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro_derive(Args, attributes(command, arg))]
pub fn args(_: TokenStream) -> TokenStream {
    TokenStream::new()
}
