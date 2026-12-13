use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::path::Path;

/// `source` in `file` as the one unit of `dir`, built with the real libclang.
fn build(dir: &Path, file: &Path, source: &str, std: &str) -> atlas_cpp::Built {
    std::fs::write(file, source).unwrap();
    let cc = dir.join("compile_commands.json");
    std::fs::write(
        &cc,
        json!([{
            "directory": dir,
            "file": file,
            "arguments": ["clang++", std, "-c", file],
        }])
        .to_string(),
    )
    .unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: dir.to_path_buf(),
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "sfinae-overload".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    })
    .unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built
}

#[test]
fn dependent_overloads_keep_only_possible_bindings() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-sfinae-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = atlas_cpp::paths::simplify(std::fs::canonicalize(dir).unwrap());
    let file = dir.join("overloads.cpp");
    let source = r#"
#include <type_traits>
#include <utility>

template<typename T> struct Box { Box(T); };
template<typename T> struct Explicit { explicit Explicit(T); };

template<typename K, typename V> struct Map {
    using Pair = std::pair<K, V>;
    void do_insert(const Pair&) {} // pair
    template<typename X, typename Y> void do_insert(X&&, Y&&) {} // binary
    void insert_box(Box<K>) {} // implicit_box
    template<typename X, typename Y> void insert_box(X&&, Y&&) {} // box_binary
    void insert_explicit(Explicit<K>) {} // explicit_box
    template<typename X, typename Y> void insert_explicit(X&&, Y&&) {} // explicit_binary
    template<typename... Args> void place(K&& k, Args&&... args) { // place
        do_insert(std::move(k), std::forward<Args>(args)...);
        insert_box(std::forward<K>(k), std::forward<Args>(args)...);
        insert_explicit(std::move(k), std::forward<Args>(args)...);
    }
    template<typename... Args> void place_all(Args&&... args) { // place_all
        do_insert(std::forward<Args>(args)...);
    }
};

#define REQUIRE(...) std::enable_if_t<(__VA_ARGS__), int> = 0
#define LEGACY(Cond) typename std::enable_if<Cond, int>::type = 0
template<typename T> using underlying_t = typename std::underlying_type<T>::type;
template<typename T> int helper(T*);
template<typename T> int helper(Box<T>);
template<typename T> auto helper(const T&) -> typename T::value_type;
template<typename T, typename = void> struct has_fn : std::false_type {};
template<typename T> struct has_fn<T, std::void_t<decltype(helper(std::declval<T>()))>> : std::true_type {};
template<typename T> struct custom;

template<typename Char, typename Out, typename T, REQUIRE(std::is_integral_v<T>)> // integral
void write(Out, T) {}
template<typename Char, typename Out, typename T, bool check = std::is_enum<T>::value && custom<T>::value, REQUIRE(check)> // enum
void write(Out, T) {}
template<typename Char, typename Out, typename T, LEGACY(!std::is_fundamental<T>::value)> // non_fundamental
void write(Out, T) {}
template<typename Char, typename Out, typename T, REQUIRE(has_fn<T>::value)> // detection
void write(Out out, const T&) { out.touch(); }
template<typename Char, typename Out, typename T, REQUIRE(std::is_same<T, Char>::value || custom<T>::value)> // unknown
void write(Out, const T&, int = 0) {}
template<typename Char, typename Out, typename T, REQUIRE(std::is_same<float, T>::value)> // float_only
void write(Out, const T&, long = 0) {}
template<typename Char, typename Out, typename E> // direct_cast
void direct_cast(Out out, E e) {
    write<Char>(out, static_cast<typename std::underlying_type<E>::type>(e));
}
template<typename Char, typename Out, typename E> // alias_cast
void alias_cast(Out out, E e) {
    write<Char>(out, static_cast<underlying_t<E>>(e));
}
template<typename Out> // known_cast
void known_cast(Out out) {
    write<char>(out, 42);
}
enum class Number : int {};
struct Output { void touch() {} };
void instantiate() { direct_cast<char>(Output{}, Number{}); }
"#;
    let built = build(&dir, &file, source, "-std=c++17");
    let base = &built.atlas.base;
    let find = |label: &str| {
        let marker = format!("// {label}");
        let line = source
            .lines()
            .position(|line| line.ends_with(&marker))
            .unwrap()
            + 1;
        base.functions
            .iter()
            .find(|f| f.line as usize == line)
            .unwrap_or_else(|| {
                panic!(
                    "missing function {label} on line {line}: {:?}",
                    base.functions
                        .iter()
                        .map(|f| (&f.name, f.line))
                        .collect::<Vec<_>>()
                )
            })
    };
    let is_edge = |from: &str, to: &str| {
        let (from_id, to_id) = (&find(from).id, &find(to).id);
        base.edges
            .iter()
            .any(|e| &e.from == from_id && &e.to == to_id)
    };
    for target in ["binary", "implicit_box", "box_binary", "explicit_binary"] {
        assert!(is_edge("place", target), "place should reach {target}");
    }
    for target in ["pair", "explicit_box"] {
        assert!(!is_edge("place", target), "place should exclude {target}");
    }
    assert!(is_edge("place_all", "binary"));
    for caller in ["direct_cast", "alias_cast", "known_cast"] {
        for target in ["integral", "unknown"] {
            assert!(is_edge(caller, target), "{caller} should reach {target}");
        }
        for target in ["enum", "non_fundamental", "detection"] {
            assert!(!is_edge(caller, target), "{caller} should exclude {target}");
        }
    }
    assert!(!is_edge("known_cast", "float_only"));
}

/// A function template outside a class template has no observed instantiations to test a C++20
/// constraint against: every constrained overload stays.
#[test]
fn concepts_outside_a_class_template_keep_every_overload() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-concepts-free-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = atlas_cpp::paths::simplify(std::fs::canonicalize(dir).unwrap());
    let file = dir.join("free.cpp");
    let source = r#"
#include <concepts>
template<std::integral U> int pick(U) { return 1; }
template<class U> requires std::floating_point<U> int pick(const U&) { return 2; }
template<class U> int pick(const U&, int = 0) requires (!std::integral<U>) { return 3; }
template<class T> int caller(T t) { return pick(t); }
int use() { return caller(1); }
"#;
    let built = build(&dir, &file, source, "-std=c++20");
    let _ = std::fs::remove_dir_all(&dir);
    let base = &built.atlas.base;
    let id = |code: &str| {
        (base.functions.iter())
            .find(|f| f.code.contains(code))
            .unwrap_or_else(|| panic!("missing {code}"))
            .id
            .clone()
    };
    let caller = id("return pick(t);");
    for target in ["return 1;", "return 2;", "return 3;"] {
        let to = id(target);
        assert!(
            base.edges.iter().any(|e| e.from == caller && e.to == to),
            "caller should reach {target}"
        );
    }
}
