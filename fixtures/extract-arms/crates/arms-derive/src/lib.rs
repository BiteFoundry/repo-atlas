//! Stands in for clap's derive: the extraction reads only the attribute's name.
use proc_macro::TokenStream;

#[proc_macro_derive(Subcommand)]
pub fn subcommand(_item: TokenStream) -> TokenStream {
    TokenStream::new()
}
