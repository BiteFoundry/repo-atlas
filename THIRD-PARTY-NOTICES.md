# 제3자 고지 (third-party notices)

repo-atlas 실행 파일, 데스크톱 앱(repo-atlas-desktop), `repo-atlas pack`이 만드는 HTML에 들어가는 남의 글꼴, npm 패키지, Rust crate와 그 라이선스.

- 이 파일은 `node scripts/third-party-notices.mjs`가 만든다. 손으로 고치지 않는다
- 의존성을 바꾸면 다시 만든다. `--check`는 이 파일이 지금 의존성과 다르면 실패한다
- crate는 `cargo metadata`에서 일반 의존성만 따라간다. 빌드할 때만 쓰는 것(build-dependencies, proc-macro)은 실행 파일에 들어가지 않아 뺀다. 실행 파일 쪽은 모든 플랫폼의 의존성을 합친 것이라 한 플랫폼의 빌드에는 이 가운데 일부만 들어간다

## 글꼴

pack HTML과 데스크톱 화면에 들어간다(라틴 글자만 남긴 WOFF2). 저작권 줄은 글꼴 파일의 name 표에서 읽었다. 라이선스 본문은 [vendor/fonts/OFL.txt](vendor/fonts/OFL.txt).

| 글꼴 | 판 | 파일 | 저작권 | 라이선스 |
|---|---|---|---|---|
| JetBrains Mono | Version 2.211 | vendor/fonts/JetBrainsMono-latin.woff2 | Copyright 2020 The JetBrains Mono Project Authors (https://github.com/JetBrains/JetBrainsMono) | OFL-1.1 (https://scripts.sil.org/OFL) |

## npm 패키지

화면 스크립트(`viewer/dist/app.js`)에 묶여 pack HTML에 들어간다. `viewer/package-lock.json`에서 개발용이 아닌 것.

| 패키지 | 판 | 라이선스 |
|---|---|---|
| csstype | 3.2.3 | MIT |
| seroval | 1.6.12 | MIT |
| seroval-plugins | 1.6.12 | MIT |
| solid-js | 1.9.19 | MIT |

## Rust crate

"들어가는 곳"의 글자:

- R: repo-atlas, 210개
- D: repo-atlas-desktop, 355개
- W: pack HTML의 WebAssembly 엔진 (viewer/dist/atlas.wasm, engine.js), 34개

라이선스별 crate 수:

| 라이선스 | crate 수 |
|---|---|
| MIT OR Apache-2.0 | 212 |
| MIT | 125 |
| Apache-2.0 OR MIT | 29 |
| Unicode-3.0 | 22 |
| Zlib OR Apache-2.0 OR MIT | 17 |
| MIT/Apache-2.0 | 10 |
| Apache-2.0 | 7 |
| Unlicense OR MIT | 7 |
| MPL-2.0 | 6 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 5 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 3 |
| Apache-2.0/MIT | 3 |
| ISC | 2 |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | 2 |
| MIT OR Zlib OR Apache-2.0 | 2 |
| Unlicense/MIT | 2 |
| Zlib | 2 |
| (MIT OR Apache-2.0) AND Unicode-DFS-2016 | 1 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| Apache-2.0 / MIT | 1 |
| Apache-2.0 AND MIT | 1 |
| Apache-2.0 OR BSL-1.0 | 1 |
| BSD-3-Clause OR MIT OR Apache-2.0 | 1 |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | 1 |
| MIT OR Apache-2.0 OR Zlib | 1 |

| crate | 판 | 라이선스 | 들어가는 곳 | 저장소 |
|---|---|---|---|---|
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | R D W | https://github.com/oyvindln/adler2 |
| aho-corasick | 1.1.5 | Unlicense OR MIT | R D W | https://github.com/BurntSushi/aho-corasick |
| allocator-api2 | 0.2.21 | MIT OR Apache-2.0 | R W | https://github.com/zakarumych/allocator-api2 |
| android_system_properties | 0.1.6 | MIT OR Apache-2.0 | D | https://github.com/nical/android_system_properties |
| anstream | 1.0.0 | MIT OR Apache-2.0 | R | https://github.com/rust-cli/anstyle.git |
| anstyle | 1.0.14 | MIT OR Apache-2.0 | R | https://github.com/rust-cli/anstyle.git |
| anstyle-parse | 1.0.0 | MIT OR Apache-2.0 | R | https://github.com/rust-cli/anstyle.git |
| anstyle-query | 1.1.5 | MIT OR Apache-2.0 | R | https://github.com/rust-cli/anstyle.git |
| anstyle-wincon | 3.0.11 | MIT OR Apache-2.0 | R | https://github.com/rust-cli/anstyle.git |
| anyhow | 1.0.104 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/anyhow |
| approx | 0.5.1 | Apache-2.0 | R | https://github.com/brendanzab/approx |
| arrayvec | 0.7.9 | MIT OR Apache-2.0 | R | https://github.com/bluss/arrayvec |
| atk | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| atk-sys | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| atomic-waker | 1.1.2 | Apache-2.0 OR MIT | D | https://github.com/smol-rs/atomic-waker |
| base64 | 0.21.7 | MIT OR Apache-2.0 | D | https://github.com/marshallpierce/rust-base64 |
| base64 | 0.23.1 | MIT OR Apache-2.0 | R D | https://github.com/marshallpierce/rust-base64 |
| bit-set | 0.8.0 | Apache-2.0 OR MIT | D | https://github.com/contain-rs/bit-set |
| bit-set | 0.11.1 | Apache-2.0 OR MIT | D | https://github.com/contain-rs/bit-vec |
| bit-vec | 0.8.0 | Apache-2.0 OR MIT | D | https://github.com/contain-rs/bit-vec |
| bit-vec | 0.10.2 | Apache-2.0 OR MIT | D | https://github.com/contain-rs/bit-vec |
| bitflags | 1.3.2 | MIT/Apache-2.0 | D | https://github.com/bitflags/bitflags |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | R D | https://github.com/bitflags/bitflags |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | D | https://github.com/RustCrypto/utils |
| block-buffer | 0.12.1 | MIT OR Apache-2.0 | R D W | https://github.com/RustCrypto/utils |
| block2 | 0.6.2 | MIT | D | https://github.com/madsmtm/objc2 |
| bs58 | 0.5.1 | MIT/Apache-2.0 | D | https://github.com/Nullus157/bs58-rs |
| bstr | 1.14.0 | MIT OR Apache-2.0 | R | https://github.com/BurntSushi/bstr |
| bytecount | 0.6.9 | Apache-2.0/MIT | R | https://github.com/llogiq/bytecount |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/Lokathor/bytemuck |
| bytes | 1.12.1 | MIT | D | https://github.com/tokio-rs/bytes |
| cairo-rs | 0.18.5 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| cairo-sys-rs | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| camino | 1.2.6 | MIT OR Apache-2.0 | D | https://github.com/camino-rs/camino |
| cargo_metadata | 0.19.2 | MIT | D | https://github.com/oli-obk/cargo_metadata |
| cargo-platform | 0.1.9 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/cargo |
| castaway | 0.2.4 | MIT | R | https://github.com/sagebind/castaway |
| cesu8 | 1.1.0 | Apache-2.0/MIT | D | https://github.com/emk/cesu8-rs |
| cfb | 0.14.0 | MIT | D | https://github.com/mdsteele/rust-cfb |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | R D W | https://github.com/rust-lang/cfg-if |
| char_str | 0.0.4 | MIT | R | https://github.com/astral-sh/char_str |
| chrono | 0.4.45 | MIT OR Apache-2.0 | D | https://github.com/chronotope/chrono |
| clang | 2.1.0 | Apache-2.0 | R | https://github.com/KyleMayes/clang-rs |
| clang-sys | 1.9.1 | Apache-2.0 | R | https://github.com/KyleMayes/clang-sys |
| clap | 4.6.7 | MIT OR Apache-2.0 | R | https://github.com/clap-rs/clap |
| clap_builder | 4.6.7 | MIT OR Apache-2.0 | R | https://github.com/clap-rs/clap |
| clap_lex | 1.1.1 | MIT OR Apache-2.0 | R | https://github.com/clap-rs/clap |
| cobs | 0.3.0 | MIT OR Apache-2.0 | R | https://github.com/jamesmunns/cobs.rs |
| colorchoice | 1.0.5 | MIT OR Apache-2.0 | R | https://github.com/rust-cli/anstyle.git |
| combine | 4.6.9 | MIT | D | https://github.com/Marwes/combine |
| compact_str | 0.9.1 | MIT | R | https://github.com/ParkMyCar/compact_str |
| compact_str | 0.10.0 | MIT | R | https://github.com/ParkMyCar/compact_str |
| const-oid | 0.10.3 | Apache-2.0 OR MIT | R D W | https://github.com/RustCrypto/formats |
| cookie | 0.18.2 | MIT OR Apache-2.0 | D | https://github.com/SergioBenitez/cookie-rs |
| core-foundation | 0.10.1 | MIT OR Apache-2.0 | D | https://github.com/servo/core-foundation-rs |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | D | https://github.com/servo/core-foundation-rs |
| core-graphics | 0.25.0 | MIT OR Apache-2.0 | D | https://github.com/servo/core-foundation-rs |
| core-graphics-types | 0.2.0 | MIT OR Apache-2.0 | D | https://github.com/servo/core-foundation-rs |
| cow-utils | 0.1.3 | MIT | R | https://github.com/RReverser/cow-utils-rs |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | D | https://github.com/RustCrypto/utils |
| cpufeatures | 0.3.1 | MIT OR Apache-2.0 | R D | https://github.com/RustCrypto/utils |
| crc32fast | 1.5.5 | MIT OR Apache-2.0 | R D W | https://github.com/srijs/rust-crc32fast |
| crossbeam-channel | 0.5.17 | MIT OR Apache-2.0 | D | https://github.com/crossbeam-rs/crossbeam |
| crossbeam-utils | 0.8.23 | MIT OR Apache-2.0 | D | https://github.com/crossbeam-rs/crossbeam |
| crossterm | 0.29.0 | MIT | R | https://github.com/crossterm-rs/crossterm |
| crossterm_winapi | 0.9.1 | MIT | R | https://github.com/crossterm-rs/crossterm-winapi |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | D | https://github.com/RustCrypto/traits |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 | R D W | https://github.com/RustCrypto/traits |
| cssparser | 0.37.0 | MPL-2.0 | D | https://github.com/servo/rust-cssparser |
| cssparser | 0.38.0 | MPL-2.0 | D | https://github.com/servo/rust-cssparser |
| ctor | 1.0.13 | Apache-2.0 OR MIT | D | https://github.com/mmastrac/linktime |
| darling | 0.24.1 | MIT | D | https://github.com/TedDriggs/darling |
| darling_core | 0.24.1 | MIT | D | https://github.com/TedDriggs/darling |
| deranged | 0.5.9 | MIT OR Apache-2.0 | R D | https://github.com/jhpratt/deranged |
| derive_more | 2.1.1 | MIT | R D | https://github.com/JelteF/derive_more |
| digest | 0.10.7 | MIT OR Apache-2.0 | D | https://github.com/RustCrypto/traits |
| digest | 0.11.3 | MIT OR Apache-2.0 | R D W | https://github.com/RustCrypto/traits |
| dirs | 7.0.0 | MIT OR Apache-2.0 | D | https://codeberg.org/dirs/dirs-rs |
| dirs-sys | 0.5.0 | MIT OR Apache-2.0 | D | https://github.com/dirs-dev/dirs-sys-rs |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| displaydoc | 0.2.7 | MIT OR Apache-2.0 | R D | https://github.com/yaahc/displaydoc |
| dlopen2 | 0.8.2 | MIT | D | https://github.com/OpenByteDev/dlopen2 |
| document-features | 0.2.12 | MIT OR Apache-2.0 | R | https://github.com/slint-ui/document-features |
| dom_query | 0.28.0 | MIT | D | https://github.com/niklak/dom_query |
| dom_query | 0.29.0 | MIT | D | https://github.com/niklak/dom_query |
| dpi | 0.1.2 | Apache-2.0 AND MIT | D | https://github.com/rust-windowing/winit |
| drop_bomb | 0.1.5 | MIT OR Apache-2.0 | R | https://github.com/matklad/drop_bomb |
| dtoa | 1.0.11 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/dtoa |
| dtoa-short | 0.3.5 | MPL-2.0 | D | https://github.com/upsuper/dtoa-short |
| dunce | 1.0.5 | CC0-1.0 OR MIT-0 OR Apache-2.0 | D | https://gitlab.com/kornelski/dunce |
| dyn-clone | 1.0.20 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/dyn-clone |
| either | 1.19.0 | MIT OR Apache-2.0 | R | https://github.com/rayon-rs/either |
| embed_plist | 1.2.2 | MIT OR Apache-2.0 | D | https://github.com/nvzqz/embed-plist-rs |
| embedded-io | 0.4.0 | MIT OR Apache-2.0 | R | https://github.com/embassy-rs/embedded-io |
| embedded-io | 0.6.1 | MIT OR Apache-2.0 | R | https://github.com/rust-embedded/embedded-hal |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | R D W | https://github.com/indexmap-rs/equivalent |
| erased-serde | 0.4.11 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/erased-serde |
| errno | 0.3.14 | MIT OR Apache-2.0 | R | https://github.com/lambda-fairy/rust-errno |
| fdeflate | 0.3.7 | MIT OR Apache-2.0 | D | https://github.com/image-rs/fdeflate |
| field-offset | 0.3.6 | MIT OR Apache-2.0 | D | https://github.com/Diggsey/rust-field-offset |
| flate2 | 1.1.11 | MIT OR Apache-2.0 | R D W | https://github.com/rust-lang/flate2-rs |
| fnv | 1.0.7 | Apache-2.0 / MIT | D | https://github.com/servo/rust-fnv |
| foldhash | 0.2.0 | Zlib | R D W | https://github.com/orlp/foldhash |
| foreign-types | 0.5.0 | MIT/Apache-2.0 | D | https://github.com/sfackler/foreign-types |
| foreign-types-shared | 0.3.1 | MIT/Apache-2.0 | D | https://github.com/sfackler/foreign-types |
| form_urlencoded | 1.2.2 | MIT OR Apache-2.0 | D | https://github.com/servo/rust-url |
| futures-channel | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| futures-core | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| futures-executor | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| futures-io | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| futures-sink | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| futures-task | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/futures-rs |
| gdk | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| gdk-pixbuf | 0.18.5 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| gdk-pixbuf-sys | 0.18.0 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| gdk-sys | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| gdkwayland-sys | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| generic-array | 0.14.7 | MIT | D | https://github.com/fizyk20/generic-array.git |
| get-size2 | 0.11.1 | MIT OR Apache-2.0 | R | https://github.com/bircni/get-size2 |
| getrandom | 0.3.4 | MIT OR Apache-2.0 | D | https://github.com/rust-random/getrandom |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | D | https://github.com/rust-random/getrandom |
| gio | 0.18.4 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| gio-sys | 0.18.1 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| glib | 0.18.5 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| glib-macros | 0.18.5 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| glib-sys | 0.18.1 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| glob | 0.3.4 | MIT OR Apache-2.0 | R D | https://github.com/rust-lang/glob |
| gobject-sys | 0.18.0 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| gtk | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| gtk-sys | 0.18.2 | MIT | D | https://github.com/gtk-rs/gtk3-rs |
| hashbrown | 0.12.3 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/hashbrown |
| hashbrown | 0.17.1 | MIT OR Apache-2.0 | R D W | https://github.com/rust-lang/hashbrown |
| heck | 0.4.1 | MIT OR Apache-2.0 | D | https://github.com/withoutboats/heck |
| heck | 0.5.0 | MIT OR Apache-2.0 | R D | https://github.com/withoutboats/heck |
| hex | 0.4.3 | MIT OR Apache-2.0 | D | https://github.com/KokaKiwi/rust-hex |
| html5ever | 0.39.0 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| html5ever | 0.40.1 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| http | 1.5.0 | MIT OR Apache-2.0 | D | https://github.com/hyperium/http |
| http-body | 1.1.0 | MIT | D | https://github.com/hyperium/http-body |
| http-body-util | 0.1.5 | MIT | D | https://github.com/hyperium/http-body |
| httparse | 1.10.1 | MIT OR Apache-2.0 | D | https://github.com/seanmonstar/httparse |
| hybrid-array | 0.4.15 | MIT OR Apache-2.0 | R D W | https://github.com/RustCrypto/hybrid-array |
| hyper | 1.12.0 | MIT | D | https://github.com/hyperium/hyper |
| hyper-util | 0.1.21 | MIT | D | https://github.com/hyperium/hyper-util |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 | D | https://github.com/strawlab/iana-time-zone |
| iana-time-zone-haiku | 0.1.2 | MIT OR Apache-2.0 | D | https://github.com/strawlab/iana-time-zone |
| icu_collections | 2.4.0 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| icu_locale_core | 2.4.0 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| icu_locale_fallback | 2.4.0 | Unicode-3.0 | R | https://github.com/unicode-org/icu4x |
| icu_locale_fallback_data | 2.4.0 | Unicode-3.0 | R | https://github.com/unicode-org/icu4x |
| icu_normalizer | 2.4.0 | Unicode-3.0 | D | https://github.com/unicode-org/icu4x |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 | D | https://github.com/unicode-org/icu4x |
| icu_properties | 2.4.0 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| icu_properties_data | 2.4.0 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| icu_provider | 2.4.0 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| icu_segmenter | 2.4.0 | Unicode-3.0 | R | https://github.com/unicode-org/icu4x |
| icu_segmenter_data | 2.4.0 | Unicode-3.0 | R | https://github.com/unicode-org/icu4x |
| ident_case | 1.0.1 | MIT/Apache-2.0 | D | https://github.com/TedDriggs/ident_case |
| idna | 1.1.0 | MIT OR Apache-2.0 | D | https://github.com/servo/rust-url/ |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT | D | https://github.com/hsivonen/idna_adapter |
| indexmap | 1.9.3 | Apache-2.0 OR MIT | D | https://github.com/bluss/indexmap |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | R D W | https://github.com/indexmap-rs/indexmap |
| indoc | 2.0.8 | MIT OR Apache-2.0 | R | https://github.com/dtolnay/indoc |
| infer | 0.22.0 | MIT | D | https://github.com/bojand/infer |
| ipnet | 2.12.2 | MIT OR Apache-2.0 | D | https://github.com/krisprice/ipnet |
| is_terminal_polyfill | 1.70.2 | MIT OR Apache-2.0 | R | https://github.com/polyfill-rs/is_terminal_polyfill |
| is-macro | 0.3.8 | Apache-2.0 | R | https://github.com/dudykr/ddbase.git |
| itertools | 0.14.0 | MIT OR Apache-2.0 | R | https://github.com/rust-itertools/itertools |
| itertools | 0.15.0 | MIT OR Apache-2.0 | R | https://github.com/rust-itertools/itertools |
| itoa | 1.0.19 | MIT OR Apache-2.0 | R D W | https://github.com/dtolnay/itoa |
| javascriptcore-rs | 1.1.2 | MIT | D | https://github.com/tauri-apps/javascriptcore-rs |
| javascriptcore-rs-sys | 1.1.1 | MIT | D | https://github.com/tauri-apps/javascriptcore-rs |
| jiff | 0.2.43 | Unlicense OR MIT | D | https://github.com/BurntSushi/jiff |
| jiff-core | 0.1.5 | Unlicense OR MIT | D | https://github.com/BurntSushi/jiff |
| jiff-tzdb | 0.1.9 | Unlicense OR MIT | D | https://github.com/BurntSushi/jiff |
| jiff-tzdb-platform | 0.1.3 | Unlicense OR MIT | D | https://github.com/BurntSushi/jiff |
| jni | 0.21.1 | MIT/Apache-2.0 | D | https://github.com/jni-rs/jni-rs |
| jni-sys | 0.3.1 | MIT OR Apache-2.0 | D | https://github.com/jni-rs/jni-sys |
| jni-sys | 0.4.1 | MIT OR Apache-2.0 | D | https://github.com/jni-rs/jni-sys |
| js-sys | 0.3.107 | MIT OR Apache-2.0 | D | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/js-sys |
| json-patch | 4.2.0 | MIT/Apache-2.0 | D | https://github.com/idubrov/json-patch |
| jsonptr | 0.7.1 | MIT OR Apache-2.0 | D | https://github.com/chanced/jsonptr |
| kasuari | 0.4.13 | MIT OR Apache-2.0 | R | https://github.com/ratatui/kasuari |
| keyboard-types | 0.8.3 | MIT OR Apache-2.0 | D | https://github.com/rust-windowing/keyboard-types |
| libappindicator | 0.9.0 | Apache-2.0 OR MIT | D |  |
| libappindicator-sys | 0.9.0 | Apache-2.0 OR MIT | D |  |
| libc | 0.2.191 | MIT OR Apache-2.0 | R D | https://github.com/rust-lang/libc |
| libloading | 0.7.4 | ISC | D | https://github.com/nagisa/rust_libloading/ |
| libloading | 0.8.9 | ISC | R | https://github.com/nagisa/rust_libloading/ |
| libm | 0.2.16 | MIT | R | https://github.com/rust-lang/compiler-builtins |
| libmimalloc-sys | 0.1.49 | MIT | R | https://github.com/purpleprotocol/mimalloc_rust/tree/master/libmimalloc-sys |
| libredox | 0.1.25 | MIT | D | https://gitlab.redox-os.org/redox-os/libredox.git |
| line-clipping | 0.3.8 | MIT OR Apache-2.0 | R | https://github.com/ratatui/line-clipping |
| linux-raw-sys | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | R | https://github.com/sunfishcode/linux-raw-sys |
| litemap | 0.8.3 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| litrs | 1.0.1 | MIT OR Apache-2.0 | R | https://github.com/LukasKalbertodt/litrs |
| lock_api | 0.4.14 | MIT OR Apache-2.0 | R D | https://github.com/Amanieu/parking_lot |
| log | 0.4.35 | MIT OR Apache-2.0 | R D | https://github.com/rust-lang/log |
| lru | 0.18.5 | MIT | R | https://github.com/jeromefroe/lru-rs.git |
| lz4_flex | 0.14.2 | MIT | R W | https://github.com/pseitz/lz4_flex |
| markup5ever | 0.39.0 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| markup5ever | 0.40.0 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| memchr | 2.8.3 | Unlicense OR MIT | R D W | https://github.com/BurntSushi/memchr |
| memoffset | 0.9.1 | MIT | D | https://github.com/Gilnaa/memoffset |
| mimalloc | 0.1.52 | MIT | R | https://github.com/purpleprotocol/mimalloc_rust |
| mime | 0.3.18 | MIT OR Apache-2.0 | D | https://github.com/hyperium/mime |
| miniz_oxide | 0.8.9 | MIT OR Zlib OR Apache-2.0 | D | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | R D W | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| mio | 1.2.4 | MIT | R D | https://github.com/tokio-rs/mio |
| muda | 0.20.0 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/muda |
| ndk | 0.9.0 | MIT OR Apache-2.0 | D | https://github.com/rust-mobile/ndk |
| ndk-context | 0.1.1 | MIT OR Apache-2.0 | D | https://github.com/rust-windowing/android-ndk-rs |
| ndk-sys | 0.6.0+11769913 | MIT OR Apache-2.0 | D | https://github.com/rust-mobile/ndk |
| new_debug_unreachable | 1.0.6 | MIT | D | https://github.com/mbrubeck/rust-debug-unreachable |
| nonmax | 0.5.5 | MIT OR Apache-2.0 | R | https://github.com/LPGhatguy/nonmax |
| num_enum | 0.7.6 | BSD-3-Clause OR MIT OR Apache-2.0 | D | https://github.com/illicitonion/num_enum |
| num_threads | 0.1.8 | MIT OR Apache-2.0 | R | https://github.com/jhpratt/num_threads |
| num-bigint | 0.5.1 | MIT OR Apache-2.0 | R | https://github.com/rust-num/num-bigint |
| num-conv | 0.2.2 | MIT OR Apache-2.0 | R D | https://github.com/jhpratt/num-conv |
| num-integer | 0.1.47 | MIT OR Apache-2.0 | R | https://github.com/rust-num/num-integer |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | R D | https://github.com/rust-num/num-traits |
| objc2 | 0.6.5 | MIT | D | https://github.com/madsmtm/objc2 |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-cloud-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-core-data | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-core-graphics | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-core-image | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-core-location | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-core-text | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-encode | 4.1.0 | MIT | D | https://github.com/madsmtm/objc2 |
| objc2-exception-helper | 0.1.1 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-foundation | 0.3.2 | MIT | D | https://github.com/madsmtm/objc2 |
| objc2-io-surface | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-quartz-core | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-ui-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-user-notifications | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| objc2-web-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT | D | https://github.com/madsmtm/objc2 |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | R D | https://github.com/matklad/once_cell |
| once_cell_polyfill | 1.70.2 | MIT OR Apache-2.0 | R | https://github.com/polyfill-rs/once_cell_polyfill |
| option-ext | 0.2.0 | MPL-2.0 | D | https://github.com/soc/option-ext.git |
| ordermap | 1.2.2 | Apache-2.0 OR MIT | R | https://github.com/indexmap-rs/ordermap |
| oxc_allocator | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_ast | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_data_structures | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_diagnostics | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_ecmascript | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_estree | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_index | 5.0.1 | MIT | R | https://github.com/oxc-project/oxc-index-vec |
| oxc_parser | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_regular_expression | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_span | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_str | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| oxc_syntax | 0.160.0 | MIT | R | https://github.com/oxc-project/oxc |
| palette | 0.7.7 | MIT OR Apache-2.0 | R | https://github.com/Ogeon/palette |
| palette_math | 0.7.7 | MIT OR Apache-2.0 | R | https://github.com/Ogeon/palette |
| pango | 0.18.3 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| pango-sys | 0.18.0 | MIT | D | https://github.com/gtk-rs/gtk-rs-core |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | R D | https://github.com/Amanieu/parking_lot |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 | R D | https://github.com/Amanieu/parking_lot |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | R D | https://github.com/servo/rust-url/ |
| phf | 0.11.3 | MIT | R | https://github.com/rust-phf/rust-phf |
| phf | 0.13.1 | MIT | D | https://github.com/rust-phf/rust-phf |
| phf | 0.14.0 | MIT | R D | https://github.com/rust-phf/rust-phf |
| phf_shared | 0.11.3 | MIT | R | https://github.com/rust-phf/rust-phf |
| phf_shared | 0.13.1 | MIT | D | https://github.com/rust-phf/rust-phf |
| phf_shared | 0.14.0 | MIT | R D | https://github.com/rust-phf/rust-phf |
| pin-project-lite | 0.2.17 | Apache-2.0 OR MIT | D | https://github.com/taiki-e/pin-project-lite |
| plist | 1.10.3 | MIT | D | https://github.com/ebarnard/rust-plist/ |
| png | 0.18.1 | MIT OR Apache-2.0 | D | https://github.com/image-rs/image-png |
| portable-atomic | 1.15.0 | Apache-2.0 OR MIT | R D | https://github.com/taiki-e/portable-atomic |
| portable-atomic-util | 0.2.8 | Apache-2.0 OR MIT | D | https://github.com/taiki-e/portable-atomic-util |
| postcard | 1.2.0 | MIT OR Apache-2.0 | R | https://github.com/jamesmunns/postcard |
| potential_utf | 0.1.6 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| powerfmt | 0.2.1 | MIT OR Apache-2.0 | R D | https://github.com/jhpratt/powerfmt |
| precomputed-hash | 0.1.1 | MIT | D | https://github.com/emilio/precomputed-hash |
| proc-macro-crate | 2.0.2 | MIT OR Apache-2.0 | D | https://github.com/bkchr/proc-macro-crate |
| proc-macro-error | 1.0.4 | MIT OR Apache-2.0 | D | https://gitlab.com/CreepySkeleton/proc-macro-error |
| proc-macro-error-attr | 1.0.4 | MIT OR Apache-2.0 | D | https://gitlab.com/CreepySkeleton/proc-macro-error |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/proc-macro2 |
| protobuf | 3.7.2 | MIT | R | https://github.com/stepancheg/rust-protobuf/ |
| protobuf-support | 3.7.2 | MIT | R | https://github.com/stepancheg/rust-protobuf/ |
| psm | 0.1.32 | MIT OR Apache-2.0 | R | https://github.com/rust-lang/stacker/ |
| quick-xml | 0.42.0 | MIT | D | https://github.com/tafia/quick-xml |
| quote | 1.0.47 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/quote |
| r-efi | 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | D | https://github.com/r-efi/r-efi |
| r-efi | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | D | https://github.com/r-efi/r-efi |
| ratatui | 0.30.2 | MIT | R | https://github.com/ratatui/ratatui |
| ratatui-core | 0.1.2 | MIT | R | https://github.com/ratatui/ratatui |
| ratatui-crossterm | 0.1.2 | MIT | R | https://github.com/ratatui/ratatui |
| ratatui-widgets | 0.3.2 | MIT | R | https://github.com/ratatui/ratatui |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib | D | https://github.com/rust-windowing/raw-window-handle |
| redox_syscall | 0.5.18 | MIT | R D | https://gitlab.redox-os.org/redox-os/syscall |
| redox_users | 0.5.3 | MIT | D | https://gitlab.redox-os.org/redox-os/users |
| ref-cast | 1.0.27 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/ref-cast |
| regex | 1.13.1 | MIT OR Apache-2.0 | R D W | https://github.com/rust-lang/regex |
| regex-automata | 0.4.18 | MIT OR Apache-2.0 | R D W | https://github.com/rust-lang/regex |
| regex-syntax | 0.8.11 | MIT OR Apache-2.0 | R D W | https://github.com/rust-lang/regex |
| reqwest | 0.13.5 | MIT OR Apache-2.0 | D | https://github.com/seanmonstar/reqwest |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT | R D | https://github.com/rust-lang/rustc-hash |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | R | https://github.com/bytecodealliance/rustix |
| rustpython-ruff_python_ast | 0.16.10 | MIT | R | https://github.com/astral-sh/ruff |
| rustpython-ruff_python_parser | 0.16.10 | MIT | R | https://github.com/astral-sh/ruff |
| rustpython-ruff_python_trivia | 0.16.10 | MIT | R | https://github.com/astral-sh/ruff |
| rustpython-ruff_source_file | 0.16.10 | MIT | R | https://github.com/astral-sh/ruff |
| rustpython-ruff_text_size | 0.16.10 | MIT | R | https://github.com/astral-sh/ruff |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/rustversion |
| ryu | 1.0.23 | Apache-2.0 OR BSL-1.0 | R | https://github.com/dtolnay/ryu |
| same-file | 1.0.6 | Unlicense/MIT | D | https://github.com/BurntSushi/same-file |
| schemars | 0.8.22 | MIT | D | https://github.com/GREsau/schemars |
| schemars | 0.9.0 | MIT | D | https://github.com/GREsau/schemars |
| schemars | 1.2.3 | MIT | D | https://github.com/GREsau/schemars |
| scip | 0.10.0 | Apache-2.0 | R | https://github.com/scip-code/scip |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 | R D | https://github.com/bluss/scopeguard |
| selectors | 0.38.0 | MPL-2.0 | D | https://github.com/servo/stylo |
| selectors | 0.41.0 | MPL-2.0 | D | https://github.com/servo/stylo |
| semver | 1.0.28 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/semver |
| seq-macro | 0.3.6 | MIT OR Apache-2.0 | R | https://github.com/dtolnay/seq-macro |
| serde | 1.0.229 | MIT OR Apache-2.0 | R D W | https://github.com/serde-rs/serde |
| serde_core | 1.0.229 | MIT OR Apache-2.0 | R D W | https://github.com/serde-rs/serde |
| serde_json | 1.0.154 | MIT OR Apache-2.0 | R D W | https://github.com/serde-rs/json |
| serde_repr | 0.1.21 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/serde-repr |
| serde_spanned | 0.6.9 | MIT OR Apache-2.0 | D | https://github.com/toml-rs/toml |
| serde_spanned | 1.1.3 | MIT OR Apache-2.0 | R D | https://github.com/toml-rs/toml |
| serde_with | 3.24.0 | MIT OR Apache-2.0 | D | https://github.com/jonasbb/serde_with/ |
| serde_with_macros | 3.24.0 | MIT OR Apache-2.0 | D | https://github.com/jonasbb/serde_with/ |
| serde-untagged | 0.1.9 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/serde-untagged |
| serialize-to-javascript | 0.1.2 | MIT OR Apache-2.0 | D | https://github.com/chippers/serialize-to-javascript |
| servo_arc | 0.4.3 | MIT OR Apache-2.0 | D | https://github.com/servo/stylo |
| servo_arc | 0.5.0 | MIT OR Apache-2.0 | D | https://github.com/servo/stylo |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | D | https://github.com/RustCrypto/hashes |
| sha2 | 0.11.1 | MIT OR Apache-2.0 | R D W | https://github.com/RustCrypto/hashes |
| signal-hook | 0.3.18 | Apache-2.0/MIT | R | https://github.com/vorner/signal-hook |
| signal-hook-mio | 0.2.5 | MIT OR Apache-2.0 | R | https://github.com/vorner/signal-hook |
| signal-hook-registry | 1.4.8 | MIT OR Apache-2.0 | R | https://github.com/vorner/signal-hook |
| simd-adler32 | 0.3.10 | MIT | R D W | https://github.com/mcountryman/simd-adler32 |
| siphasher | 1.0.4 | MIT OR Apache-2.0 | R D | https://github.com/jedisct1/rust-siphash |
| slab | 0.4.12 | MIT | D | https://github.com/tokio-rs/slab |
| smallvec | 1.16.5 | MIT OR Apache-2.0 | R D | https://github.com/servo/rust-smallvec |
| smawk | 0.3.3 | MIT | R | https://github.com/mgeisler/smawk |
| socket2 | 0.6.5 | MIT OR Apache-2.0 | D | https://github.com/rust-lang/socket2 |
| softbuffer | 0.4.8 | MIT OR Apache-2.0 | D | https://github.com/rust-windowing/softbuffer |
| soup3 | 0.5.0 | MIT | D | https://gitlab.gnome.org/World/Rust/soup3-rs |
| soup3-sys | 0.5.0 | MIT | D | https://gitlab.gnome.org/World/Rust/soup3-rs |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | R D | https://github.com/storyyeller/stable_deref_trait |
| stacker | 0.1.25 | MIT OR Apache-2.0 | R | https://github.com/rust-lang/stacker |
| static_assertions | 1.1.0 | MIT OR Apache-2.0 | R | https://github.com/nvzqz/static-assertions-rs |
| streaming-iterator | 0.1.9 | MIT OR Apache-2.0 | R | https://github.com/sfackler/streaming-iterator |
| string_cache | 0.9.0 | MIT OR Apache-2.0 | D | https://github.com/servo/string-cache |
| string_cache | 0.11.0 | MIT OR Apache-2.0 | D | https://github.com/servo/string-cache |
| strsim | 0.11.1 | MIT | R D | https://github.com/rapidfuzz/strsim-rs |
| strum | 0.28.0 | MIT | R | https://github.com/Peternator7/strum |
| swift-rs | 1.0.9 | MIT OR Apache-2.0 | D | https://github.com/Brendonovich/swift-rs |
| syn | 1.0.109 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/syn |
| syn | 2.0.119 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/syn |
| syn | 3.0.10 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/syn |
| sync_wrapper | 1.0.2 | Apache-2.0 | D | https://github.com/Actyx/sync_wrapper |
| synstructure | 0.14.0 | MIT | R D | https://github.com/mystor/synstructure |
| tao | 0.37.2 | Apache-2.0 | D | https://github.com/tauri-apps/tao |
| tao-macros | 0.1.4 | MIT OR Apache-2.0 | D | https://github.com/tauri-apps/tao |
| tauri | 2.12.5 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/tauri |
| tauri-runtime | 2.12.2 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/tauri |
| tauri-runtime-wry | 2.12.3 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/tauri |
| tauri-utils | 2.10.2 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/tauri |
| tendril | 0.5.1 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| textwrap | 0.16.4 | MIT | R | https://github.com/mgeisler/textwrap |
| thin-vec | 0.2.21 | MIT OR Apache-2.0 | R | https://github.com/mozilla/thin-vec |
| thiserror | 1.0.69 | MIT OR Apache-2.0 | R D | https://github.com/dtolnay/thiserror |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | R D W | https://github.com/dtolnay/thiserror |
| time | 0.3.55 | MIT OR Apache-2.0 | R D | https://github.com/time-rs/time |
| time-core | 0.1.9 | MIT OR Apache-2.0 | R D | https://github.com/time-rs/time |
| tinystr | 0.8.5 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| tinyvec | 1.13.3 | Zlib OR Apache-2.0 OR MIT | R D | https://github.com/Lokathor/tinyvec |
| tokio | 1.54.1 | MIT | D | https://github.com/tokio-rs/tokio |
| tokio-util | 0.7.20 | MIT | D | https://github.com/tokio-rs/tokio |
| toml | 1.2.1+spec-1.1.0 | MIT OR Apache-2.0 | R D | https://github.com/toml-rs/toml |
| toml_datetime | 0.6.3 | MIT OR Apache-2.0 | D | https://github.com/toml-rs/toml |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | R D | https://github.com/toml-rs/toml |
| toml_edit | 0.20.2 | MIT OR Apache-2.0 | D | https://github.com/toml-rs/toml |
| toml_parser | 1.1.5+spec-1.1.0 | MIT OR Apache-2.0 | R D | https://github.com/toml-rs/toml |
| toml_writer | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 | R D | https://github.com/toml-rs/toml |
| tower | 0.5.3 | MIT | D | https://github.com/tower-rs/tower |
| tower-http | 0.6.11 | MIT | D | https://github.com/tower-rs/tower-http |
| tower-layer | 0.3.3 | MIT | D | https://github.com/tower-rs/tower |
| tower-service | 0.3.3 | MIT | D | https://github.com/tower-rs/tower |
| tracing | 0.1.44 | MIT | D | https://github.com/tokio-rs/tracing |
| tracing-core | 0.1.36 | MIT | D | https://github.com/tokio-rs/tracing |
| tray-icon | 0.25.1 | MIT OR Apache-2.0 | D | https://github.com/tauri-apps/tray-icon |
| tree-sitter | 0.27.2 | MIT | R | https://github.com/tree-sitter/tree-sitter |
| tree-sitter-go | 0.25.0 | MIT | R | https://github.com/tree-sitter/tree-sitter-go |
| tree-sitter-language | 0.1.9 | MIT | R | https://github.com/tree-sitter/tree-sitter |
| try-lock | 0.2.5 | MIT | D | https://github.com/seanmonstar/try-lock |
| typeid | 1.0.3 | MIT OR Apache-2.0 | D | https://github.com/dtolnay/typeid |
| typenum | 1.20.1 | MIT OR Apache-2.0 | R D W | https://github.com/paholg/typenum |
| unicode_names2 | 1.3.0 | (MIT OR Apache-2.0) AND Unicode-DFS-2016 | R | https://github.com/progval/unicode_names2 |
| unicode-id-start | 1.5.0 | (MIT OR Apache-2.0) AND Unicode-3.0 | R | https://github.com/Boshen/unicode-id-start |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | R D W | https://github.com/dtolnay/unicode-ident |
| unicode-normalization | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | R | https://github.com/unicode-rs/unicode-normalization |
| unicode-segmentation | 1.13.3 | MIT OR Apache-2.0 | R D | https://github.com/unicode-rs/unicode-segmentation |
| unicode-truncate | 2.0.1 | MIT OR Apache-2.0 | R | https://github.com/Aetf/unicode-truncate |
| unicode-width | 0.2.3 | MIT OR Apache-2.0 | R | https://github.com/unicode-rs/unicode-width |
| url | 2.5.8 | MIT OR Apache-2.0 | D | https://github.com/servo/rust-url |
| urlpattern | 0.6.0 | MIT | D | https://github.com/denoland/rust-urlpattern |
| utf_types | 1.0.0 | Apache-2.0 OR MIT | R D | https://github.com/hsivonen/utf_types |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT | R D | https://github.com/hsivonen/utf8_iter |
| utf8parse | 0.2.2 | Apache-2.0 OR MIT | R | https://github.com/alacritty/vte |
| uuid | 1.29.2 | Apache-2.0 OR MIT | D | https://github.com/uuid-rs/uuid |
| walkdir | 2.5.0 | Unlicense/MIT | D | https://github.com/BurntSushi/walkdir |
| want | 0.3.2 | MIT | D | https://github.com/seanmonstar/want |
| wasi | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | R D | https://github.com/bytecodealliance/wasi |
| wasip2 | 1.0.4+wasi-0.2.12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | D | https://github.com/bytecodealliance/wasi-rs |
| wasm-bindgen | 0.2.130 | MIT OR Apache-2.0 | D W | https://github.com/wasm-bindgen/wasm-bindgen |
| wasm-bindgen-futures | 0.4.80 | MIT OR Apache-2.0 | D | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/futures |
| wasm-bindgen-shared | 0.2.130 | MIT OR Apache-2.0 | D W | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/shared |
| wasm-streams | 0.5.0 | MIT OR Apache-2.0 | D | https://github.com/MattiasBuelens/wasm-streams/ |
| web_atoms | 0.2.6 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| web_atoms | 0.3.0 | MIT OR Apache-2.0 | D | https://github.com/servo/html5ever |
| web-sys | 0.3.107 | MIT OR Apache-2.0 | D | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/web-sys |
| web-time | 1.1.0 | MIT OR Apache-2.0 | D | https://github.com/daxpedda/web-time |
| webkit2gtk | 2.0.2 | MIT | D | https://github.com/tauri-apps/webkit2gtk-rs |
| webkit2gtk-sys | 2.0.2 | MIT | D | https://github.com/tauri-apps/webkit2gtk-rs |
| webview2-com | 0.39.1 | MIT | D | https://github.com/wravery/webview2-rs |
| webview2-com-sys | 0.39.1 | MIT | D | https://github.com/wravery/webview2-rs |
| winapi | 0.3.9 | MIT/Apache-2.0 | R D | https://github.com/retep998/winapi-rs |
| winapi-i686-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | R D | https://github.com/retep998/winapi-rs |
| winapi-util | 0.1.11 | Unlicense OR MIT | D | https://github.com/BurntSushi/winapi-util |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | R D | https://github.com/retep998/winapi-rs |
| window-vibrancy | 0.8.1 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/tauri-plugin-vibrancy |
| windows | 0.62.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_aarch64_gnullvm | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_aarch64_msvc | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_i686_gnu | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_i686_msvc | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_x86_64_gnu | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_x86_64_gnullvm | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows_x86_64_msvc | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-collections | 0.3.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-core | 0.62.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-future | 0.3.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | R D | https://github.com/microsoft/windows-rs |
| windows-numerics | 0.3.1 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-result | 0.4.1 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-strings | 0.5.1 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-sys | 0.45.0 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | R D | https://github.com/microsoft/windows-rs |
| windows-targets | 0.42.2 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-threading | 0.2.1 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| windows-version | 0.1.7 | MIT OR Apache-2.0 | D | https://github.com/microsoft/windows-rs |
| winnow | 0.5.40 | MIT | D | https://github.com/winnow-rs/winnow |
| winnow | 1.0.5 | MIT | R D | https://github.com/winnow-rs/winnow |
| wit-bindgen | 0.57.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | D | https://github.com/bytecodealliance/wit-bindgen |
| writeable | 0.6.4 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| wry | 0.57.2 | Apache-2.0 OR MIT | D | https://github.com/tauri-apps/wry |
| yoke | 0.8.4 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| yoke-derive | 0.8.4 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| zerofrom | 0.1.8 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| zerofrom-derive | 0.1.8 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| zerotrie | 0.2.5 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| zerovec | 0.11.9 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| zerovec-derive | 0.11.7 | Unicode-3.0 | R D | https://github.com/unicode-org/icu4x |
| zlib-rs | 0.6.8 | Zlib | R D W | https://github.com/trifectatechfoundation/zlib-rs |
| zmij | 1.0.23 | MIT | R D W | https://github.com/dtolnay/zmij |
| zmij_ecma | 1.0.23 | MIT | R | https://github.com/magic-akari/zmij_ecma |
