use super::*;

#[test]
fn file_api_maps_only_the_installed_staged_headers() {
    let b = fixture(
        "headers",
        &[
            ("include/pub.h", "int top(void);"),
            ("include/pub/api.h", "int nested(void);"),
            ("include/private/secret.h", "int secret(void);"),
            (
                "api.c",
                r#"
#include "pub.h"
#include "pub/api.h"
#include "private/secret.h"
int top(void) { return 1; }
int nested(void) { return 2; }
int secret(void) { return 3; }
"#,
            ),
        ],
        true,
    );
    let mut regs: Vec<_> = b
        .atlas
        .base
        .commands
        .iter()
        .filter(|c| c.group == "FFI")
        .map(|c| c.reg.as_deref().unwrap())
        .collect();
    regs.sort();
    assert_eq!(regs, ["include/pub.h:1", "include/pub/api.h:1"]);
}
