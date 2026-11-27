# Rust 16단계 결과: 자기 지도로 찾은 빈틈과 구조 정리

repo-atlas 자신의 지도(main `ca163f2`)를 만들어 보고 나온 일을 함. 측정은 2026-11-27, Linux 개발 VM(8코어, 31GB)에서 함. Rust 1.99.1, `rust-analyzer 1.99.1 (58cf8f9 2026-10-13)`. 시각은 UTC.

## 진행

- 자기 지도에서 빈틈 둘을 봄. `syn` 방문자(`syntax.rs`의 `Walker`와 그 아래 약 110개)가 커맨드에서 닿지 않는 것으로 나옴. `build`, `validate`, `diff`, `pack`은 `main.rs`의 분기 안에서 바로 처리해서 설정 파일 없이는 핸들러가 없음
- 차례: 16-1(빈틈 고치기) → 16-2와 16-3(구조) → 16-4(빈틈이 생기는 다른 원인). 커밋 차례는 16-1, 16-2, 16-4, 16-3
- 16-1, 16-2, 16-4는 이 세션에서 함. 16-3은 Herdr 작업자 셋(Claude Sonnet 5.5)이 각자 worktree(시작 `cacd910`)에서 나란히 함(06:40~06:56). 세 커밋을 `s16`에 cherry-pick으로 옮김. 충돌 없음
- 작업 브랜치 `s16`(main `ca163f2`에서 시작)

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 16-1 되부름 엣지 | 자기 지도의 방문자가 `build`에서 닿음, 감시 넷과 uv, qdrant의 새 엣지 전수 판정, 고정 사례 데이터 그대로 | 지킴. 자기 지도 `dyn` 0 → 61, 닿지 않는 함수 154 → 44. 새 엣지 tokio-console 6, uv 3, qdrant 7 모두 맞음. mdbook, rust-playground, rustypaste는 데이터가 바이트 단위로 같음 |
| 16-2 CLI 분기 | 하는 일과 `--help` 그대로, 설정 없이 핸들러 | 지킴. 하위 명령 일곱의 `--help`가 글자까지 같음. 인라인 핸들러 4 → 0 |
| 16-3 큰 함수 나누기 | 데이터 바이트 단위로 같음, 나눈 함수 200줄 이하 | 지킴. 고정 입력 20개의 출력이 나누기 전 실행 파일과 바이트 단위로 같음. `check.sh` 통과 |
| 16-4 serde 속성 함수 | 엣지와 다른 칸 그대로, 고정 사례 | 지킴. `libTrait`만 늘어남(uv 23, qdrant 68, mdbook 3) |

## 16-1 되부름 엣지

`crates/atlas-extract/src/callback.rs`. 규칙은 BUILD-GUIDE 2.1의 "되부름".

- 바깥 trait이 저장소 구현을 되부르는 곳(`Visit::visit_file`과 `visit::visit_*(self, …)`, `Iterator::sum`, `fmt::write`)에서 그 구현의 메서드마다 `dyn` 엣지(`conf: "inferred"`)를 이음
- 처음 판은 타입을 이름으로만 맞춰 uv에 18개, qdrant에 28개를 더함. 부르는 곳을 본 것 가운데 틀린 것
  - qdrant `atomic_save`의 `E::from(Error::new(…))`: 타입 매개변수 `E`로 부른 `from`인데 첫 인자의 타입 이름 `Error`로 `io::Error`의 `From` 구현과 맞음. uv `build_frontend`에서 이름이 `Error`인 타입 열셋의 `from`으로 간 13개도 같은 꼴로 봄(부르는 곳은 찾지 못함)
  - qdrant `MergeInOrder::new`의 `iter: Iter`는 타입 매개변수인데 `blobstore`의 `Iter` 둘과 맞음
- 고친 판: 타입을 심볼로 가림(부르는 파일이 이름을 적은 것 하나), 범위 안 타입 매개변수 이름은 뺌, trait 경로 호출은 경로가 그 trait이고 구현 메서드가 `self`를 받을 때만. 남은 엣지를 모두 부르는 곳에서 확인함
- 고친 판은 맞던 것도 일부 뺌. 부르는 파일이 타입 이름을 적지 않은 곳이라 가리지 못함(qdrant `SegmentHolder::sort_segment_ids_by_flush_dependency`의 `iter.by_ref().collect()` → `TopoSortIter::next`). 처음 판에서 빠진 uv 15개, qdrant 21개를 하나씩 판정하지는 않음

| 대상 | 새 엣지 | 부르는 곳 |
|---|---:|---|
| 자기 지도 | 61 | `syntax::parse`, `Walker::visit_select`, `mcp::manual`, `mcp::rmcp`, `returns_value`, `pat_names`, `tagged_methods`의 `syn::visit` 호출 |
| tokio-console | 6 | `Builder::spawn`의 `layer.with_filter(filter)` → `ConsoleLayer`의 `Layer` 콜백 여섯 |
| uv | 3 | `temp_file.write_all` → `NamedTempFile`의 `write`, `flush`, `max_compatibility.max` → `TagCompatibility::cmp` |
| qdrant | 7 | `PostingIterator` 값의 `map`, `filter` → `next`, `size_hint`, `count`, `values.any` → `ValuesIter::next` |
| mdbook, rust-playground, rustypaste | 0 | 데이터가 바이트 단위로 같음 |

- 고정 사례 `extract-generic`에 `walk.rs`를 더함(`Iterator::sum`, `fmt::write`, 타입을 모르는 값). 색인은 `cargo run -p atlas-extract --example generic-index`로 다시 만듦. `workspace.json`에 `dev_deps: []`가 새로 적힘(15-4의 칸)
- 구현의 메서드를 모두 이음. 라이브러리가 그 가운데 어느 것을 부르는지는 인덱스에 없음. `write_all`이 `flush`를 부르지 않는 것처럼 실제로 불리지 않는 메서드도 이어짐

## 16-2 CLI 분기

- `run()`의 분기 몸통을 `run_build`, `run_validate`, `run_diff`, `run_tui`, `run_pack`으로 옮김. `build`의 옵션 21개는 `BuildArgs`(`clap::Args`)로 묶음
- 바꾸기 전과 뒤의 `repo-atlas --help`와 하위 명령 여섯의 `--help`가 같음
- 자기 지도에서 CLI 커맨드 여섯이 설정 파일 없이 핸들러를 가짐. 전에 설정으로 나눴던 `build`(Rust)와 `build --lang cpp`는 이제 `run_build` 하나로 둘 다 닿음

## 16-3 큰 함수 나누기

작업자마다 맡은 파일만 고침. 처리 순서를 바꾸지 않고 단계마다 함수로 뺌.

| 함수 | 전(줄) | 후(줄) | 새 함수 중 가장 긴 것 |
|---|---:|---:|---|
| `atlas_extract::adapters::find` | 1,223 | 38 | `derive_picks` 81 |
| `atlas_extract::extract` | 648 | 98 | `collect_defs` 132 |
| `atlas_model::validate::validate` | 566 | 48 | `replay_commits` 159 |
| `atlas_layout::layout` | 358 | 42 | |
| `atlas_engine::diff::Engine::compare` | 333 | 67 | |

- 확인: 나누기 전(`0407484`)과 뒤(`31a83b1`)의 release 실행 파일로 uv, qdrant, mdbook(SCIP 고정), C/C++ 고정 사례 일곱(`cpp-mini`, `cpp-cli`, `cpp-http`, `cpp-core`, `cpp-indirect`, `cpp-precise`, `cpp-tests`)의 데이터와 각 데이터의 `validate --format json`을 만들어 20개 모두 바이트 단위로 같음
- 작업자의 확인 4는 처음에 C/C++ 일곱이 다르게 나옴. 확인 스크립트가 C/C++ 고정 사례를 `s16` 폴더에서 읽었고, 그 사이 `s16`에 16-4가 커밋돼 데이터의 `base.commit`(sha, 제목)만 달라진 것. 확인 스크립트를 짠 쪽의 실수이고 위의 비교로 다시 확인함
- `viewer/dist/atlas.wasm`은 엔진, 모델, 레이아웃을 다시 빌드해 1,713,869 → 1,714,606바이트. `scripts/golden.mjs --check` 통과
- atlas-cpp의 큰 함수(`assemble` 683줄, `tests_api::Found::new` 491줄, `cli::commands` 373줄)는 손대지 않음

## 16-4 serde 속성 함수

- 닿지 않는 함수 가운데 `#[serde(skip_serializing_if = "is_zero")]`처럼 serde 속성이 문자열로 적은 함수가 nowhere로 나옴. derive가 만든 구현이 부르는 함수라 쓰이지 않는 함수가 아님
- 이런 함수에 `libTrait`을 `serde::Serialize`나 `serde::Deserialize`로 적음(DATA-SCHEMA 3장). 닿지 않는 함수를 셀 때 library로 감
- 고정 사례 `extract-serde`(serde 1.0.229, `Cargo.lock`은 `extract-mini`와 같은 판)와 `tests/serde.rs`를 더함. 색인은 `cargo run -p atlas-extract --example serde-index`

| 대상 | 표시된 함수 | 닿지 않는 함수 library / underLibrary / nowhere |
|---|---:|---|
| uv | 23 | 1084 / 184 / 445 |
| qdrant | 68 | 1311 / 294 / 2157 |
| mdbook | 3 | 26 / 9 / 18 |
| 자기 지도 | 4 | 13 / 1 / 30 |

- 표시를 몇 개 원문과 맞춰 봄(qdrant `is_hnsw_diff_empty`, `default_on_disk_payload_opt`, `deserialize_factor`, uv `ExcludeNewerPackage::is_empty`). 모두 그 이름의 serde 속성이 있음
- 엣지와 함수의 다른 칸은 그대로

## 자기 지도 전후

설정 파일 없이 만든 `s16` 끝(`dc56f5a`)의 지도. 전은 main `ca163f2`에 설정 파일(커맨드 다섯)을 준 것.

| 항목 | 전 | 후 |
|---|---:|---:|
| 함수 | 1,232 | 1,330 |
| 엣지 call / dyn | 2,601 / 0 | 2,879 / 61 |
| 커맨드에서 닿는 함수 | 87.5% | 96.7% |
| 닿지 않는 함수 library / underLibrary / nowhere | 46 / 74 / 34 | 13 / 1 / 30 |
| 인라인 핸들러 | 4 | 0 |
| 200줄이 넘는 함수 | 16 | 10(atlas-cpp 6) |

- 함수가 98개 는 것은 16-3에서 나눈 함수와 16-1, 16-4의 새 코드
- 남은 nowhere 30개는 시험이나 예제, 데스크톱 앱(`desktop/`, 따로 된 workspace)만 부르는 공개 함수와 `is_empty` 같은 작은 함수. 지울 것은 찾지 못함
- build는 색인 34.4초, 추출 0.9초(07:09). 15분 부하 평균이 07:10에 5.27(작업자 셋과 확인이 돈 뒤)

## 확인

- `scripts/check.sh` 통과(`dc56f5a` 앞의 `70110d2`), `scripts/smoke.sh` 통과
- 감시(Rust 넷) 모두 기준 안. rust-playground의 `fn_unreachable` 경고 1개가 없어져 기준을 고침(`dc56f5a`)

## 재지 못한 것

- C/C++ 감시 다섯(rocksdb 등)은 다시 돌리지 않음. C/C++ 쪽에서 바뀐 코드는 16-3의 `validate`뿐이고, 고정 사례 일곱의 데이터와 검사 결과가 바이트 단위로 같음
- 16-1의 새 엣지를 감시 대상 밖의 저장소에서 표본으로 판정하지 않음. 넷과 uv, qdrant는 전수로 봄

## 남은 것

- 속도(A): `build`의 색인 40초와 큰 저장소의 추출
- 화면 쪽 큰 함수: `atlas_tui::chart::rows` 271줄, `impact::rows_for` 270줄. 추출기의 `clap_builder::find` 317줄, `generic::narrow` 299줄
- 웹 뷰어(TypeScript)는 지도에 없음
- 함수 설명 없음 523개(39%)
