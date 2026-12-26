# atlas-data 형식 (repo-atlas/1)

뷰어(`viewer/template.html`)가 읽는 데이터 파일 하나의 형식. 뷰어에는 저장소 데이터가 전혀 없고, 이 파일만 바꾸면 다른 저장소의 지도가 된다. 예시는 `fixtures/strata/atlas-data.json`.

## 1. 흐름

| 단계 | 도구 | 결과 |
|---|---|---|
| 데이터 만들기 | `repo-atlas build <cargo workspace 폴더>` (BUILD-GUIDE 2장) | `atlas-data.json` |
| 검사 | `repo-atlas validate <파일>` | 오류가 있으면 종료 코드 1 |
| 비교 | `repo-atlas diff <파일> [--base <sha>] [--head <sha>]` | 판정, 영향받는 커맨드, 다시 돌릴 테스트. `--format json`은 10장 형식 |
| 스냅샷 비교 | `repo-atlas diff-data <base 파일> <head 파일> [--format text\|json] [--renames <json>] [--expect refactor]` | 두 파일의 호출 그래프 차이: 함수(`added`, `removed`, `bodyChanged`, `semanticOnly`), 엣지, 커맨드 도달. 종료 코드 0, `--expect refactor` 위반이면 1, 못 읽으면 2 |
| 스냅샷 비교 (delta) | `repo-atlas diff-data <base 파일> --delta <delta.json> [--format text\|json] [--renames <json>] [--expect refactor]` | head 파일 대신 `repo-atlas update`의 delta를 기준에 적용해 같은 비교를 함. 다른 기준으로 만든 delta면 종료 코드 2 |
| 개인 작업 공간 | `repo-atlas update <기준 파일> <저장소> --out <delta.json>` | Rust와 C/C++ 데이터에서, 기준 데이터와 지금 작업 트리의 차이만 담은 delta (12장). `repo-atlas mcp <기준 파일> --delta <delta.json>`이 기준 위에 얹어 답함 |
| MCP 서버 | `repo-atlas mcp <파일> [--report <report.json>] [--delta <delta.json>] [--coverage <coverage.json>] [--metrics <metrics.json>] [--repo <폴더>]`, 여러 데이터는 `repo-atlas mcp --data <이름>=<파일>…` | 에이전트가 쓰는 stdio MCP 서버. 도구 11개 (16장) |
| 테스트 커버리지 | `repo-atlas ingest-coverage <파일> [--test <ID=PATH>]… [--input <파일\|폴더>] -o <coverage.json>` | 커버리지 사이드카 (14장). `mcp --coverage`가 읽음 |
| 프로파일, 변경 이력 | `repo-atlas ingest-profile <파일> --input <파일> -o <metrics.json>`, `repo-atlas ingest-history <파일> --input <파일> -o <metrics.json>` | 지표 사이드카 (15장). `mcp --metrics`가 읽음 |
| 품질 기준 | `repo-atlas gate <파일> --report <report.json> [--prev <이전 파일>] [--prev-report <이전 report.json>] [기준 옵션…]` | 검사마다 통과 여부. 종료 코드 0, 기준 미달이면 1, 인자나 파일 문제면 2 |
| 패킹 | `repo-atlas pack <파일> --out repo-atlas.html` | 오프라인 단일 HTML. 데이터는 묶은 형식(9장)으로 들어감 |

- 패킹은 검사를 먼저 돌리고, 오류가 하나라도 있으면 파일을 만들지 않음
- `--encoding json`으로 패킹하면 데이터를 압축 없이 넣음. 디버깅용
- 템플릿을 http로 띄우면 같은 폴더의 `atlas-data.json`이나 `?data=<경로>`를 읽음. 나중에 라이브 모드가 이 경로를 씀

## 2. 최상위

| 필드 | 필수 | 내용 |
|---|---|---|
| `schema` | 필수 | `"repo-atlas/1"`. 다르면 뷰어가 열지 않음 |
| `repo` | 필수 | `name`, 선택: `badge`(헤더에 붙는 표시), `example`, `version`, `lang`(소스 언어. 아래), `library`(`true`면 외부 커맨드 없는 라이브러리: `cmd_none`이 경고가 되고, 커맨드가 0개일 때 `atlas_smells`가 `unreached`를 생략) |
| `snapshot` | 선택 | 이 데이터가 어느 소스 상태인지: `{id, label?, toolVersion?}`. `id`는 `build --snapshot-id`에 준 이름(`P4:14679153`, git sha 등), `label`은 `--snapshot-label`, `toolVersion`은 만든 repo-atlas의 버전. C/C++ 빌드에 `--snapshot-id`를 줄 때만 들어가고, 없는 데이터는 전과 같음. `diff-data`와 MCP 답의 머리글이 그대로 보여 줌 |
| `index` | 선택 | `repo-atlas build`가 기본이 아닌 cargo feature로 색인했을 때 그 설정: `{features?: [이름], allFeatures?: true, noDefaultFeatures?: true}`. `features`는 `--features`(또는 `atlas.toml`의 `[index]`)에 준 이름을 정렬하고 겹친 것을 뺀 것(`["render", "self-update"]`, `uv-dev/render` 같은 이름도 그대로). 없으면 기본 feature로 색인한 데이터. 히스토리의 모든 스냅샷이 같은 설정. 화면과 엔진은 읽지 않고, `build --append`가 설정이 같은지 볼 때 씀(BUILD-GUIDE 2.7) |
| `compileConfig` | 선택 | C/C++ 데이터가 어느 컴파일 설정으로 색인됐는지: `{target?, stds?, defines?, defineSets?}`. 컴파일 명령의 인자에서만 만들어 같은 명령이면 언제나 같음. `target`은 모든 번역 단위가 같은 `--target`을 줄 때만 그 값, `stds`는 쓰인 `-std=` 값을 정렬한 목록, `defines`는 모든 번역 단위에 공통인 매크로 정의(`NAME`, 값이 1이 아니면 `NAME=값`), `defineSets`는 서로 다른 정의 집합의 수(2 이상이면 번역 단위마다 `#if` 가지가 다를 수 있음). 해당 인자가 하나도 없으면 필드가 없고, 화면과 엔진은 읽지 않음 |
| `surfaces` | 선택 | 저장소 밖에서 이름으로 쓰는 공개 접점(Tcl 커맨드, 앱 변수, 메시지) 목록 (13장). 없으면 전과 같고, 화면은 읽지 않음. 엔진의 영향 분석(`atlas_impact`)이 읽음 |
| `refs` | 선택 | 호출이 아닌 저장소 심볼(타입, 필드, 전역 변수, 열거자, 매크로)을 어느 함수가 참조하는지의 색인 (17장). C/C++ 추출기가 넣음. 없으면 전과 같고, 화면은 읽지 않음. MCP `atlas_refs`가 읽음 |
| `noCode` | 선택 | `true`면 `build --no-code`로 만든 본문 없는 데이터: 모든 함수의 `code`가 `""`이고 `signature`와 `metrics`가 대신 있음 (18장). 없으면 전과 같음 |
| `fileHashes` | 선택 | `{파일 경로: 해시}`. 마지막 스냅샷에서 함수가 있는 저장소 파일마다, 빌드가 읽은 바이트의 해시(SHA-256 앞 16바이트를 소문자 16진수 32자로). C/C++ 빌드가 소스를 읽는 동안 파일이 바뀌지 않았을 때만 넣고, `--include-root`로 붙인 바깥 폴더의 파일은 넣지 않음. 화면과 엔진은 읽지 않고, `repo-atlas mcp --repo`가 지금 파일과 비교함(16장). v0.3.12에서 더함 |
| `crates` | 필수 | `[{id, name}]`. 순서대로 색이 정해짐 (7색 반복) |
| `base` | 필수 | 기준 스냅샷. `commit`, `functions`, `edges`, `commands`, 선택: `tests`(기준 커밋의 테스트 목록), `testCoverage`(테스트 선택을 넓힐 때 쓰는 패키지 목록). 둘 다 7장 |
| `commits` | 선택 | 기준 이후 머지된 커밋. 오래된 것부터. 없으면 히스토리 띠와 영향 범위 탭이 숨음 |
| `tests` | 선택 | 테스트 선택에 쓰는 테스트 목록 |
| `couplings` | 선택 | 호출 그래프에 안 나타나는 데이터 결합 |
| `policy` | 선택 | 전체 실행 규칙 |
| `ui` | 선택 | 첫 화면, 검색 예시 질문, 안내 문구 |
| `statechart` | 선택 | TLA+ 상태 차트와 action을 구현하는 함수 (11장). 있으면 뷰어에 상태 차트 탭이 생김 |

**`repo.lang`**: 데이터를 만든 저장소의 언어. `rust`, `c`, `cpp`, `python`, `tcl`, `typescript`, `javascript`, `go` 중 하나이고(`atlas_model::LANGS`) 없으면 `rust`. 다른 문자열은 `repo_lang_invalid`, 문자열이 아니면 `field_type_invalid`(8장). Rust 추출기(`repo-atlas build`)는 넣지 않으므로 Rust 데이터는 이 필드가 생기기 전과 바이트 단위로 같고, 읽기, 검사, 패킹, 엔진 결과, 화면도 같음. 엔진은 읽지 않고 화면만 읽음.

`c`나 `cpp`이면 웹, 터미널, 데스크톱(웹 화면을 씀)이 이렇게 보임. 예시는 `fixtures/cpp-synth/atlas-data.json`

- `crates`는 CMake 타깃(실행 파일과 라이브러리)이라 화면의 "crate"를 "타깃"으로 씀: 거치는 타깃 수, 타깃 단위로 접은 지도, 공통 유틸 규칙의 넓힌 범위
- `dyn` 엣지는 가상 함수 호출이라 "dyn 구현체" 대신 "가상 호출", 판정 규칙은 "가상 함수 구현체를 거치는 경로"
- 코드 강조: 주석(`//`, 한 줄 안의 `/* */`, `*`로 시작하는 블록 주석 안의 줄), 접두사가 붙은 문자열과 문자(`u8"…"`, `L'x'`), 전처리 줄(`#if`, `#include`), C와 C++ 키워드, 대문자 매크로와 상수(`O_RDWR`), 대문자로 시작하는 타입, 자릿수 구분자가 있는 수(`1'000'000`)
- 긴 함수 이름: 지도 노드는 360픽셀, 터미널은 칸 너비에 맞춰 매개변수 목록(`Server::handle(…)`), 템플릿 인자(`LruCache<…>::get(…)`), 앞쪽 이름공간(`…::get(…)`) 순으로 줄이고, 그래도 길면 끝을 자름. 지도의 툴팁과 함수 상세는 이름 전체. 웹의 목록과 트리는 `::`, 쉼표, 여는 괄호 뒤에서 줄을 바꿈
- 파일 표시: 경로 옆에 `.c`는 C, `.cc`, `.cpp`, `.cxx`는 C++, `.h`는 헤더(`lang`이 `c`면 C 헤더), `.hpp`, `.hh`, `.hxx`는 C++ 헤더
- 다시 돌릴 테스트 명령: `cargo nextest` 대신 `ctest --output-on-failure -R '^(이름|이름)$'`(테스트 이름의 정규식 문자는 앞에 `\`를 붙여 막음). 전체 실행과, 공통 유틸 규칙으로 넓힌 선택은 ctest가 의존 타깃으로 고를 수 없어 `ctest --output-on-failure` 전체

## 3. 함수 (function)

| 필드 | 필수 | 내용 |
|---|---|---|
| `id` | 필수 | 데이터 안에서 쓰는 짧은 키. 커밋 사이에서 바뀌면 안 됨 |
| `symbol` | 권장 | SCIP 심볼. 커밋 사이 diff의 근거 |
| `crate` | 필수 | `crates[].id` 중 하나 |
| `name` | 필수 | 화면에 보일 이름. 예: `Wal::append` |
| `file`, `line` | 필수 | 정의 위치. `line`은 정수 |
| `summary` | 권장 | 한국어 요약 한두 문장 |
| `keywords` | 선택 | 검색어 목록 |
| `doc` | 선택 | 문서 주석의 첫 문단을 한 줄로 이은 것. 첫 문단이 한 문장뿐이라 `summary`와 같으면 넣지 않음. 검색이 보고, 함수 상세에 요약 다음으로 보임 |
| `code` | 필수 | 함수 본문 원문. 최상위 `noCode: true`인 데이터에서는 `""` (18장) |
| `hash` | 필수 | `code`의 본문 해시 (5장). `noCode` 데이터에서는 지우기 전 본문의 해시 |
| `signature` | 선택 | 선언부 한 줄(본문의 `{` 앞까지, 공백은 하나로). `build --no-code`가 넣음 (18장) |
| `metrics` | 선택 | 본문에서 잰 정적 지표 `{cyclomatic, maxNesting, params, loopDepth?}`(모두 0 이상 정수, `loopDepth`는 루프가 없으면 없음). `build --no-code`가 넣음 (18장) |
| `hub` | 선택 | 공통 유틸이면 `{callers: 호출 지점 수}` |
| `note` | 선택 | 함수 상세에 보일 메모 |
| `endLine` | 선택 | 정의가 끝나는 줄(1부터, 그 줄 포함). C/C++와 Rust 추출기가 넣음 |
| `unresolvedCalls` | 선택 | 이 함수 안에서 IR 복원 뒤에도 대상을 정하지 못한 호출 지점 수. C/C++ 추출기가 넣음 |
| `indirectCalls` | 선택 | 이 함수 안의 간접 호출 지점 중 대상이 하나도 없는 것의 수. C/C++ 추출기가 넣음 |
| `unindexedCalls` | 선택 | 저장소 안에 선언된 함수를 부르는데 그래프 엣지가 하나도 생기지 않은 호출 지점 수(정의가 색인되지 않은 파일에 있는 경우 등). 자기 호출과 IR로 복원한 지점은 빼고, 테스트 번역 단위의 호출은 세지 않음. C/C++ 추출기가 넣음 |
| `externalCalls` | 선택 | 저장소 밖에 선언된 함수(시스템, 서드파티 라이브러리)를 부르는 호출 지점 수. 저장소 안의 재정의로 풀린 외부 가상 호출은 빼고, 테스트 번역 단위의 호출은 세지 않음. 완전성 판정에는 들지 않음. C/C++ 추출기가 넣음 |
| `partial` | 선택 | `true`면 이 함수를 정의한 번역 단위가 전부 컴파일 오류나 못 찾은 헤더가 있던 것. 본문의 호출이 빠졌을 수 있음. C/C++ 추출기가 그럴 때만 넣음 |
| `semHash` | 선택 | 전처리를 거친 뒤의 정규화한 AST 해시. 주석, 공백, 서식만 바뀌면 같음. C/C++ 추출기가 넣음 |
| `semLines` | 선택 | 전처리를 거친 뒤 함수 본문에서 활성인 AST 노드가 차지하는 서로 다른 줄의 수(매크로는 펼쳐진 줄로 셈). 꺼진 `#if` 분기의 줄은 세지 않음. C/C++ 추출기가 `semHash`와 함께 넣고, 본문 없이 초기화 목록만 있는 생성자는 `0` |
| `depHash` | 선택 | 이 함수가 부르는 함수(병합된 피호출자)와 참조하는 비호출 심볼(17장)의 시그니처를 묶은 해시. 본문이 그대로여도 의존하는 것이 바뀌면 달라짐. C/C++ 추출기가 넣음 |
| `meta` | 선택 | 언어 심볼 정보: `{access?, qualifiers?, declSite?, overrides?}`. 아래 |
| `libTrait` | 선택 | 저장소 밖에 정의된 trait의 구현 메서드이면 그 trait의 경로(`core::fmt::Display`). `#[serde(...)]` 속성이 이름으로 적은 함수이면 `serde::Serialize`나 `serde::Deserialize`. 라이브러리 코드가 부르는 함수라 그래프 엣지가 닿지 않아도 됨 |

- `meta.access`: `public`, `protected`, `private`. `meta.qualifiers`: `virtual`, `const`, `static` 같은 한정어 목록. `meta.declSite`: 선언 위치 `{file, line, col?}`(정의와 다른 헤더의 선언). `meta.overrides`: 이 메서드가 재정의하는 기반 메서드 `[{symbol, name}]`(`symbol`은 Clang USR, `name`은 `Base::predict`). 순수 가상 메서드처럼 본문이 없는 기반 메서드는 함수 목록에 없고 이 목록으로만 나타남(MCP `atlas_symbol`의 `declaredOnly`)
- `unresolvedCalls`, `indirectCalls`, `unindexedCalls`가 모두 0이면 그 함수의 나가는 엣지는 색인한 빌드 설정과 범위 안에서 전부(MCP의 `exact_within_scope`), 하나라도 0보다 크면 하한(`lower_bound`), 그 밖(셋 중 없는 필드가 있음)은 알 수 없음(`unknown`). `externalCalls`는 따로 셈: 저장소 밖 함수는 그래프에 없으므로 그 호출이 있어도 `exact_within_scope`일 수 있음. 들어오는 엣지는 언제나 하한
- `partial: true`인 함수는 세 수가 0이어도 하한(`lower_bound`): 오류가 난 번역 단위에서는 clang이 호출 지점 자체를 못 봤을 수 있어 그 수를 믿을 수 없음. MCP `atlas_trace`의 `target`과 `atlas_symbol`의 `function`에 `partial: true`로 보이고, `false`나 없는 것은 보이지 않음
- `endLine`, `unresolvedCalls`, `indirectCalls`, `unindexedCalls`, `externalCalls`, `meta`, `partial`, `semHash`, `semLines`, `depHash`, `signature`, `metrics`가 없는 데이터는 전과 똑같이 읽히고 검사됨
- `semHash`와 `depHash`는 `hash`(5장, 본문 글자의 해시)와 따로 있음. MCP `atlas_symbol`의 `function`에 있을 때만 보이고, `atlas_graph_diff`가 두 데이터 모두에 있을 때 비교에 씀(16장)
- 실제 데이터에서 `id`는 `symbol`에서 만든다. 같은 심볼이면 커밋이 달라도 같은 `id`
- `repo-atlas build`의 `id`는 심볼의 경로를 `::`로 이은 것: `shop_core::validate`, `shop_core::FileStore::read_all`, trait 구현이면 `shop_core::<MemStore as Store>::get`. 같은 경로를 여러 파일이 정의하면(실행 파일마다 있는 `main` 등) 뒤에 `@파일`을 붙임. 그래도 한 파일 안에서 겹치면(두 함수 안에 따로 둔 `struct Visitor`의 같은 trait 구현 등) 둘째부터 적힌 차례대로 `#2`, `#3`을 붙임
- `name`은 `Type::method`나 함수 이름. 같은 이름이 여럿이면 trait 메서드는 뒤에 trait을, 나머지는 앞에 모듈을 붙임(`build::execute`)
- 예시 데이터의 `symbol`은 SCIP 형식을 흉내 낸 값이다. 실제 rust-analyzer 출력과 다를 수 있음
- `repo-atlas build`의 `summary`와 `doc`은 함수의 문서 주석에서 만든다. rust-analyzer가 주는 것(`///`, `/** */`, `#[doc = …]`)을 쓰고, 그것이 없으면 함수 본문 첫머리의 `//!`를 읽음(rust-analyzer의 SCIP에는 빠져 있음). `summary`는 첫 문장, `doc`은 첫 문단. 파일 맨 위의 `//!`(모듈 문서)는 넣지 않음. 그 파일의 모든 함수에 같은 글이 반복되기 때문
- `doc`이 없는 데이터는 전과 똑같이 읽히고 검사됨
- `repo-atlas build`의 `libTrait`: 함수 심볼이 `impl#[타입][Trait]메서드().` 꼴이고, syn이 본 그 함수의 `impl Trait for 타입` 블록에서 trait 이름 자리의 SCIP 심볼이 workspace 밖 패키지의 것일 때 넣음. 값은 그 심볼의 정의 경로라서 쓴 이름이 아니라 정의된 곳을 가리킴(`fmt::Display`, `std::fmt::Display`는 모두 `core::fmt::Display`, `serde::Serialize`는 `serde_core::ser::Serialize`, `FromStr`은 `core::str::traits::FromStr`). 커맨드에서 닿는 함수에도 넣음
- `repo-atlas build`의 serde 속성 함수: 구조체, enum, 필드, variant의 `#[serde(...)]`에 문자열로 적은 함수. `skip_serializing_if`, `serialize_with`, `with = "모듈"`의 `serialize`는 `serde::Serialize`, `default = "…"`, `deserialize_with`, `with`의 `deserialize`는 `serde::Deserialize`. derive가 만든 구현이 부르는데 그 구현에는 SCIP 심볼이 없어서, 정의 경로가 아니라 이 두 이름을 씀. 경로의 마지막 마디가 함수 이름이고 그 앞 마디가 그 함수가 든 타입이나 모듈. 마디가 하나면 속성이 있는 파일의 자유 함수이거나 그 파일이 `use`로 들인 함수. 후보가 여럿이면 속성이 있는 파일의 것, 없으면 그 파일이 이름을 적은 것을 고르고, 그래도 여럿이거나 없으면(표준 라이브러리의 `Vec::is_empty`, 다른 crate의 모듈) 적지 않음
- `libTrait`이 닿지 않는 것: derive가 만든 구현(`#[derive(Debug)]`의 `fmt`)은 SCIP에 정의가 없어 그래프 함수가 아님. `macro_rules!`로 만든 구현은 syn이 impl 블록을 보지 못해 표시하지 않음(uv와 qdrant에서 0건). 저장소 안 trait의 구현은 그래프의 dyn 엣지로 닿으므로 표시하지 않음
- `libTrait`이 없는 데이터는 전과 똑같이 읽히고 검사되며 화면도 같음

## 4. 엣지, 커맨드

**엣지 (edge)**: `{from, to, kind, cond?, via?, conf?, ctx?, sites?, candidates?}`
- `kind`: `call`, `mw`, `dyn`, `chan`, `spawn`, `net`
- `cond`는 같은 호출자·대상·종류의 모든 지점을 감싸는 공통 조건이다. 중첩된 조건은 바깥쪽부터 `[outer] && [inner]`처럼 표시한다. 공통 조건이 없으면 생략한다. C/C++에서는 소스에 적힌 `if`, `else`, `switch`/`case`, `?:`의 조건 글자(주석을 빼고 공백을 하나로)이고 값을 계산하지 않으므로, 함께 성립할 수 없는 조건이 붙은 경로도 남는다. 같은 함수를 직접 호출하고 스레드에서도 실행하면 `call`과 `spawn` 엣지가 각각 기록된다.
- `via`: 연결의 근거를 표시하는 이름. `flush 채널 ⇢`는 채널을 통한 전달을, `implicit Drop`은 해당 함수에서 소유한 값이 정상 종료 또는 언와인드 경로에서 정리될 수 있음을 나타낸다. 소멸 호출은 `kind: "call"`, `conf: "inferred"`로 저장한다. `MIR call`은 stable MIR에서 확인한 직접 호출을 나타낸다.
- `conf`: 타입으로 확정하지 못한 엣지면 `"inferred"`
- `ctx`는 공용 함수가 전달받은 채널이나 trait 구현에 따라 다음 호출이 달라질 때 사용한다. 예를 들어 호출자의 엣지에 `[{"to":"c0"}]`가 있으면 도착 함수에 `c0`로 들어간다. 그 함수에서 `[{"from":"c0"}]`인 엣지는 따라갈 수 있고 `[{"from":"c1"}]`인 엣지는 제외된다. 이름은 각 함수 안에서만 의미가 있다.
- 문맥을 모르는 진입점에서는 가능한 경로를 보수적으로 유지한다. `ctx`가 없는 기존 엣지는 그대로 따라가며 도착 함수는 기본 상태에서 시작한다. 같은 함수를 서로 다른 문맥으로 방문할 수 있으므로 순회를 구현할 때는 함수 ID와 문맥을 함께 기록한다.
- `sites`: 이 엣지의 호출 지점 `[{line, col?, loopDepth?, cond?}]`. `from` 함수의 파일 안 위치이고 줄, 칸 순으로 정렬해 겹친 것을 뺌. 위치를 모르면 필드가 없음. `loopDepth`는 그 지점을 감싼 `from` 함수의 루프 수이고 루프 밖이면 없음(Rust와 C/C++ 추출기가 넣음). `cond`는 그 지점을 감싼 조건 전체(`cond`와 같은 형식)이고 조건 밖이면 없음. 엣지의 `cond`는 모든 지점에 공통인 부분이라, 지점마다 다른 안쪽 조건은 `sites[].cond`에만 있음(C/C++ 추출기가 넣음). C/C++ 추출기와 Rust 추출기(소스에 적힌 참조에서 나온 `call`, `spawn`, `dyn` 엣지)가 넣고, `diff-data`의 `edges.added`/`removed`와 MCP `atlas_trace`가 그대로 보여 줌. 엣지의 같고 다름은 `(from, to, kind)`로만 보므로 `sites`, `via`, `conf`, `ctx`만 바뀐 엣지는 `diff-data`의 `edgeMetadataChanged`에만 세어짐
- `candidates`: `dyn` 엣지의 호출 지점 하나가 가리키는 동적 디스패치 후보의 수(자신 포함). 1이면 그 지점의 대상이 이것 하나뿐이고, 크면 넓게 추정한 것. 엣지에 지점이 여럿이면 그중 가장 작은 수. C/C++ 추출기가 `sites`가 있는 `dyn` 엣지에만 넣고, 엣지의 같고 다름에는 들지 않음
- 촌수의 간접 판정은 `chan`, `spawn`, `net`을 건널 때

**`via` 값**: 화면에 그대로 보이는 글이라 고정 값과 이름을 끼운 값이 섞여 있음. `<…>`는 소스의 이름

| 값 | 만드는 곳 | 뜻 |
|---|---|---|
| (없음) | 전부 | 소스에 적힌 직접 호출 |
| `mono` | C/C++, Rust | 소스가 아니라 컴파일러가 인스턴스화한 코드(LLVM IR, 단형화 결과)에서 찾은 호출 |
| `macro:<이름>` | C/C++ | 매크로 `<이름>`의 확장 안에 적힌 직접 호출. 소스의 그 줄에는 매크로 이름만 보임 |
| `callback:<이름>` | C/C++ | 색인 밖 외부 함수 `<이름>`에 인자로 넘긴 호출 가능한 값(함수, 람다). 그 함수가 부를 수 있다고 추정한 것이라 `conf: "inferred"`. 이름을 모르면 `callback:external` |
| `template receiver` | C/C++ | 템플릿 인자 타입의 메서드 호출 |
| `implicit dtor` | C/C++ | 범위를 벗어나거나 임시 값이 없어질 때 불리는 소멸자 |
| `<표> 표`, `<이름> 콜백`, `<이름> 함수 포인터` | C/C++ | 함수 포인터 표, 콜백 인자, 함수 포인터 변수를 거친 간접 호출 |
| `<구조체>.<필드>` | C/C++ | 멤버 함수 포인터나 함수 포인터 필드를 거친 호출 |
| `<이름> 채널 ⇢` | C/C++, Rust | 채널이나 큐로 넘긴 값을 받는 쪽 |
| `cpython`, `pybind11`, `ctypes`, `py embed` | C/C++ ↔ Python 다리 | 확장 모듈 등록, ctypes 호출, 내장 인터프리터 |
| `tcl file`, `tcl eval` | C/C++ ↔ Tcl 다리 | Tcl 스크립트 실행 |
| `MIR call`, `MIR dyn closure` | Rust | stable MIR에서 확인한 호출 |
| `implicit Drop` | Rust | 소유한 값이 정리될 때 불리는 `Drop` |
| `spawn evidence` | Rust | 스레드나 태스크로 실행한 근거 |
| `vtable as <trait>`, `unsize as <trait>` | Rust | trait 객체로 바뀐 타입의 구현 |
| `std bound(<trait>) <타입>` | Rust | 표준 라이브러리 제네릭이 trait 경계로 부르는 구현 |
| `fn pointer table` | Rust | 함수 포인터 표 |
| `const <이름>`, `static <이름>` | Rust | 상수나 static 초기값에 든 함수 |
| `callback <패키지>::<메서드>` | Rust | 외부 crate에 넘긴 콜백 |
| `log::<매크로>!`, `log::logger` | Rust | 로그 매크로가 부르는 `Log` 구현 |
| `clap value_parser` | Rust | clap이 부르는 값 파서 |
| `gRPC <이름> ⇢`, `CLI <이름> ⇢`, `<동사> <경로> ⇢`, `bin:<이름>` | Rust | 네트워크나 프로세스 경계를 건너는 연결 |
| `http`, `tauri invoke`, `ts callback`, `ts spawn` | TypeScript | fetch, Tauri 명령, 콜백, 비동기 실행 |

Go 추출기의 값은 `crates/atlas-go/src/resolve.rs`의 고정 문자열. 새 값이 생겨도 읽는 쪽은 `via`를 글로만 다루고, MCP 안내문이 뜻을 정해 둔 것은 `mono`, `macro:<이름>`, `callback:<이름>`

단일 스냅샷의 `report.inferredEdges`는 `atlas-data.json`에서
`jq '[.base.edges[] | select(.conf == "inferred")] | length'`로 검산한다.
직접 해석한 `spawn`은 이 수에서 빠지고, `?` 오류 변환으로 추론한 `call`은 포함된다.
히스토리 빌드의 report는 마지막 스냅샷을 기준으로 하므로 해당 시점의 엣지로 계산한다.

**커맨드 (command)**: `{id, group, verb, label, root, desc?, reg?}`
- `group`: 왼쪽 목록의 묶음. 예: `HTTP API`, `gRPC`, `CLI`, `내부 트리거`
- `verb`: `GET`, `PUT`, `POST`, `DELETE`, `gRPC`, `CLI`, `TIMER` 등
- `root`: 핸들러 함수의 `id`
- `reg`: 등록 위치 `파일:줄`

## 5. 본문 해시

- `scripts/lib/hash.mjs`의 `bodyHash(code)` (해시 v1): 아래 규칙으로 정규화한 문자열의 SHA-256 앞 16자리(16진수 소문자)
  - 주석을 지움: `//`, `///`, `//!`, `/* */`. 블록 주석은 Rust처럼 중첩을 셈
  - 문자열, 바이트 문자열, raw 문자열(`r"…"`, `r#"…"#`, `br"…"`), 문자 리터럴은 쓰인 그대로 둠. 안의 `//`나 공백도 그대로
  - 따옴표 뒤 한 글자 다음에 따옴표가 오지 않으면 문자 리터럴이 아니라 수명이나 레이블(`'a`, `'static`, `'outer`)
  - 토큰 사이의 공백과 주석은 없앰. 단 단어 문자(글자, 숫자, `_`) 둘 사이에는 공백 하나를 남김. `pub fn`은 `pub fn`, `foo( a )`는 `foo(a)`
  - 줄 끝(CRLF, LF)은 공백과 같음. 글자 단위는 유니코드 코드 포인트
- 그래서 줄바꿈이나 들여쓰기만 바꾼 커밋, 주석이나 문서 주석만 고친 커밋은 "수정"이 아님
- 경계 사례 43개가 `fixtures/hash/cases.json`에 있고, 다른 언어 구현도 이 사례를 모두 통과해야 함
- 뷰어는 두 스냅샷에서 같은 `id`의 `hash`가 다르면 "수정"으로 표시. 주석만 고친 커밋은 수정으로 잡히지 않음
- 추출 파이프라인도 같은 규칙을 써야 함 (Rust는 `atlas_model::hash::body_hash`). `repo-atlas validate`가 모든 함수의 해시를 다시 계산해 대조
- 최상위 `noCode: true`인 데이터에서 `code`가 `""`인 함수는 다시 계산할 본문이 없으므로 `hash`가 16진수 소문자 16자리인지만 봄. 아니면 `fn_hash_mismatch`. `code`가 남아 있는 함수와 `noCode`가 없는 데이터는 전처럼 다시 계산해 대조 (18장)

## 6. 커밋 (commit)

`{sha, title, pr?, mergedAt?, files, delta}`

- `files`: `[{path, add, del}]`. 함수 diff에 드러나지 않는 변경(Cargo.lock 등)을 판정하는 데 씀
- `delta`: 직전 스냅샷에서 이 커밋 스냅샷으로 가는 변경분

| delta 필드 | 내용 |
|---|---|
| `functions.added` | 새 함수. 전체 레코드 |
| `functions.modified` | 바뀐 함수. 바뀐 필드만이 아니라 **전체 레코드** |
| `functions.removed` | 지운 함수의 `id` 목록. 그 함수에 닿는 엣지도 함께 지워짐 |
| `edges.added` | 새 엣지 |
| `edges.removed` | `[{from, to}]` |
| `commands.added`, `commands.removed` | 커맨드 추가(전체 레코드), 삭제(`id`) |
| `tests.added`, `tests.modified`, `tests.removed` | 기준 커밋의 `base.tests`에 적용하는 테스트 변경. 추가와 수정은 전체 레코드, 삭제는 식별자 목록 |
| `testCoverage` | 이 커밋에서 패키지 목록(`TestPackage`, 7장)이 달라졌을 때 그 전체. 없으면 앞 스냅샷의 목록 그대로 |

- 적용 순서: 함수 추가와 수정, 함수 삭제, 엣지 삭제, 엣지 추가, 커맨드 삭제, 커맨드 추가
- 뷰어는 기준 스냅샷에 커밋 변경분을 차례로 적용해 원하는 커밋의 스냅샷을 만듦. 두 스냅샷의 그래프끼리 비교하므로 소스 텍스트 diff는 쓰지 않음
- 커밋을 많이 담으면 기준 스냅샷을 앞으로 옮겨 적용할 변경분 수를 줄임

## 7. 테스트, 데이터 결합, 정책, 화면

**테스트 레코드** `{id?, name, crate, kind?, framework?, entry, entryCtx?, deps?, unresolved?, inputFiles?, since?}`

- `inputFiles`는 Rust 테스트 본문에서 `include_str!("상대경로")`로 직접 읽는 파일을 저장소 루트 기준 경로로 기록한다. 비교 구간에서 이 경로의 내용이 바뀌면 해당 테스트를 선택할 수 있다. `[]`는 수집한 경로가 없다는 뜻이고, 필드 생략은 이 정보를 수집하지 않았다는 뜻이다.
- Rust 색인에서 `id`는 패키지, Cargo 타깃, 테스트 경로를 담는다. 다른 타깃의 동명 테스트는 서로 다른 레코드를 갖는다.
- `deps`는 이 테스트가 의존하는 상수·정적 변수(`const`), Serde 타입(`type`), 테스트 전용 헬퍼(`helper`)의 `{id, kind, hash}` 목록이다. 비교 구간에서 지문이 바뀌면 선택 이유에 항목의 종류와 식별자가 나온다. Serde 타입 지문은 타입 전체에 적용된다.
- `entryCtx`는 특정 진입점에서 이 테스트가 사용할 수 있는 호출 문맥을 `{entry, ctx}`로 기록한다. 하위 프로세스에 넘긴 인자나 구체적인 드라이버 타입을 확인할 수 있으면 해당 경로를 따라간다. 진입점의 문맥을 확인할 수 없으면 가능한 경로를 모두 고려한다.
- 최상위 `tests`는 마지막 커밋의 테스트 목록이다. `base.tests`는 기준 커밋의 테스트 목록이고, 히스토리가 커밋별 테스트 변경(`delta.tests`, 6장)을 담을 때만 있다. 새 히스토리에서는 `base.tests`와 커밋별 변경을 적용해 비교 시점의 진입점과 의존성을 복원한다. 구버전 자료를 그대로 열면 저장 당시의 테스트 목록과 `since`를 사용한다.
- `unresolved`는 이 테스트와 그 헬퍼에서 분석이 따라가지 못한 곳을 적은 문자열 목록이다(예: `"unresolved child-process target"`). 정렬하고 겹친 것을 뺀다. 그런 곳이 없으면 필드가 없다. 이 필드가 있는 테스트는 `entry`가 비어 있어도 `test_entry_empty` 경고를 내지 않는다.
- `base.testCoverage`와 커밋의 `delta.testCoverage`는 `TestPackage` 레코드 `{name, dir, deps?}`의 목록이다. `name`은 패키지 이름, `dir`은 저장소 루트에서 본 패키지 폴더, `deps`는 그 패키지가 의존하는 패키지 이름(일반, dev 의존성을 정렬하고 겹친 것을 뺀 것). 엔진이 테스트 선택을 넓힐 때, 바뀐 패키지에 의존하는 패키지를 `deps`로 따라간다. `base.testCoverage`는 기준 커밋의 목록이고 `delta.testCoverage`는 그 커밋에서 목록이 달라졌을 때의 전체다. Rust 추출기가 넣고, 없는 데이터는 전과 똑같이 읽힌다.
- `framework`: C/C++ 시험의 시험 틀(`gtest`, `Catch2`, `doctest`, `ctest`, 또는 `atlas.toml`의 `[cpp] test_macros`에 적은 매크로 이름). Rust 데이터에는 없음
- `entry`: 테스트가 직접 부르는 함수 `id` 목록. 여기서 바뀐 함수에 닿으면 선택됨
- `since`: 이 테스트가 추가된 커밋의 `sha`. 그 커밋을 포함하는 비교에서는 "추가된 테스트"로 선택
- 실제 제품에서는 커버리지로 `entry`가 놓치는 런타임 호출을 보정

**데이터 결합**: `{id, label, functions, note}`
- 같은 데이터 형식을 공유하는 함수 묶음. 하나라도 바뀌면 나머지에 닿는 커맨드와 테스트를 영향 범위에 넣음
- 사람이 등록하거나 statechart의 상태 변수 매핑(trace.json)에서 가져옴

**정책**: `{fullRunPaths, fullRunLabel?}`
- `fullRunPaths`: 정규식 문자열 목록. 바뀐 파일 경로가 하나라도 맞으면 PR 단계에서 전체 실행
- `fullRunLabel`: 판정 규칙 화면에 보일 설명

**화면**: `{start?: {command, function}, samples?, searchPlaceholder?, catalogNote?}`
- `start`가 없으면 첫 커맨드와 그 핸들러로 시작

## 8. validate가 잡는 것

모든 항목에 고정된 코드가 붙음. 같은 입력이면 같은 코드가 같은 순서로 나옴. 코드마다 망가진 데이터 사례가 `fixtures/validate/cases.json`에 있음.

오류 (데이터를 쓸 수 없음, pack이 거부)

| 대상 | 코드 |
|---|---|
| 형식 | `schema_mismatch`, `repo_name_missing`, `repo_lang_invalid`, `crate_duplicate`, `crate_name_missing`, `base_commit_missing` |
| 함수 | `fn_field_missing`, `fn_line_not_int`, `fn_crate_unknown`, `fn_code_missing`, `fn_hash_mismatch`, `fn_duplicate` |
| 필드 | `field_unknown`: 이 문서에 없는 필드. 오타를 잡음. `id`는 `base.functions[3].sumary` 같은 경로 |
| 필드 | `field_type_invalid`: 필드 값의 형식이 틀림 (`keywords`가 문자열, `pr`이 음수, 배열 항목이 숫자 등). `id`는 `ui.samples[1]` 같은 경로. `null`은 필드가 없는 것으로 봄 |
| 필드 | `field_missing`: 위 코드들이 따로 다루지 않는 필수 필드가 없음 (`crates[].id`, `couplings[].label`, `hub.callers` 등) |
| id | `id_numeric`: 함수나 커맨드 id가 숫자로만 됨. JS 객체가 숫자 키를 앞으로 정렬해 순서 규칙(10장)이 깨지므로 금지 |
| 엣지 | `edge_from_unknown`, `edge_to_unknown`, `edge_kind_invalid`, `edge_conf_invalid` |
| 커맨드 | `cmd_field_missing`, `cmd_root_unknown`, `cmd_duplicate`, `cmd_none`(`repo.library: true`이면 경고로 내려감) |
| 커밋 | `commit_sha_invalid`, `commit_files_invalid`, `delta_fn_add_exists`, `delta_fn_mod_unknown`, `delta_fn_del_unknown`, `delta_edge_del_unknown`, `delta_cmd_add_exists`, `delta_cmd_del_unknown`, `cmd_root_vanished` |
| 그 밖 | `test_name_missing`, `test_since_unknown`, `test_entry_unknown`, `coupling_fn_unknown`, `policy_regex_invalid`, `ui_start_cmd_unknown`, `ui_start_fn_unknown` |
| 참조 색인 | `ref_sym_unknown`: `refs.byFn`의 `sym`이 `refs.symbols`의 범위 밖 (17장). `id`는 그 함수의 id |
| 상태 차트 | `sc_state_duplicate`, `sc_state_unknown`, `sc_action_duplicate`, `sc_action_unknown`, `sc_fn_unknown`, `sc_test_unknown`, `sc_bug_invalid` (11장) |

경고 (pack은 진행)

- `fn_symbol_missing`, `fn_summary_missing`, `cmd_reg_missing`, `cmd_none`(`repo.library: true`일 때), `commit_title_missing`, `test_entry_empty`, `fn_unreachable`
- `sc_init_missing`, `sc_action_unmapped` (11장)

알림 (경고로 세지 않음)

- `fn_library_called`: 어느 커맨드에서도 닿지 않는 함수 중 라이브러리가 부르는 구현(`libTrait`이 있는 함수)의 수, 그 구현에서만 닿는 함수의 수, 많은 trait 다섯. 그런 함수가 없으면 나오지 않음

어느 커맨드에서도 닿지 않는 함수는 셋으로 나눔. 라이브러리가 부르는 구현, 그 구현에서 엣지를 따라 닿는 함수(라이브러리가 부르는 구현에서 닿음), 나머지. `fn_unreachable`은 나머지만 세고, 앞의 둘은 `fn_library_called`가 셈. 앞의 둘이 하나도 없으면 `fn_unreachable`의 문장은 전과 같음. 촌수, 검색 순위, 영향 범위 같은 계산은 이 나눔을 쓰지 않음

`policy.fullRunPaths` 정규식은 JS와 Rust가 똑같이 해석하는 범위만 허용: 문자 클래스, 수량자, 앵커, 그룹과 `|`, 이스케이프. 전방탐색, 후방탐색, 역참조, 인라인 플래그는 `policy_regex_invalid`.

`line`은 0 이상 4294967295 이하 정수, `files`의 `add`와 `del`은 0 이상 정수. 벗어나면 `fn_line_not_int`, `commit_files_invalid`.

검사를 통과한 데이터는 항상 타입 있는 레코드로 읽힘. `cargo test`(`crates/atlas-model/tests/golden_validate.rs`)가 사례 데이터의 필드를 하나씩 다른 형식의 값으로 바꾸거나 지운 모든 경우로 이 성질을 확인함. `statechart`가 있는 사례 데이터로도 같은 방법으로 확인함.

`--format json`은 `{ok, errors, warnings, infos}`이고 `infos`는 알림이 있을 때만 있음. 각 항목은 `{code, where, id, message}`. `where`는 `root`, `base`, `commit <sha>`, `tests`, `couplings`, `policy`, `ui`, `statechart`, `refs` 중 하나이고, `message`는 사람용 문장이라 바뀔 수 있음.

## 9. 크기

- 예시 데이터: 함수 58개, 커밋 5개. 원본 62KB, 패킹해 넣은 크기 16KB
- 1.2M줄 규모 추정은 BUILD-GUIDE 3장. 소스 코드가 대부분을 차지함
- `pack`은 이 JSON을 그대로 넣지 않고 묶은 형식(`atlas_model::packed`)으로 넣음. 이 문서의 JSON 형식(repo-atlas/1)과 `validate`, `diff`는 그대로
  - 묶은 형식에 일부러 넣지 않는 것: 최상위 `refs`, 함수의 `endLine`, `unresolvedCalls`, `indirectCalls`, `meta`, `partial`, `semHash`, `semLines`, `depHash`, `signature`, `metrics`와 엣지의 `sites`, `candidates`. 화면이 쓰지 않는 리팩터링용 정보라서 빼며, 묶은 것을 다시 풀면 이 필드들은 없음. `snapshot`은 들어감. 이 정보가 필요한 `diff-data`와 MCP는 `atlas-data.json`을 읽음
  - 머리글의 판 번호: 4(2에서 함수 열에 `doc`을, 3에서 `libTrait`을, 4에서 엣지 열에 `ctx`를 더함). 페이지는 자기 엔진을 함께 담으므로 다른 판을 읽을 일이 없고, `decode`는 판 3도 읽음. 판을 올리는 기준은 20장
  - 구조: 문자열 표 하나와, base와 커밋마다의 함수, 엣지, 커맨드 목록을 문자열 번호의 열 배열로. 나머지(저장소, crate, 커밋 머리, 테스트, 결합, 정책, ui)는 JSON. gzip 후 base64
  - 코드 본문: 함수 256개씩 묶어 묶음마다 gzip 후 base64. 화면은 그 묶음의 함수를 처음 보여 줄 때 풂
  - 합성 데이터 함수 5.6만 개: 원본 88,870KB, 넣은 크기 7,596KB

## 10. 계산 순서 규칙

계산의 기준 구현은 `crates/atlas-engine`이고, 결과는 `fixtures/<이름>/golden/`에 고정되어 있음. 뷰어는 같은 엔진을 WebAssembly로 돌림(`crates/atlas-wasm`). 다른 언어로 엔진을 만들 때 아래 순서를 지켜야 같은 결과가 나옴.

- 함수, 커맨드는 데이터에 적힌 순서를 유지. 커밋이 추가한 것은 끝에 붙고, 수정한 것은 제자리, 삭제한 것은 빠짐
- 엣지는 출발 함수별로 묶이고, 묶음 안에서는 데이터 순서. 커밋이 추가한 엣지는 그 출발 함수 묶음의 끝에 붙음
- 최단 경로: 핸들러에서 너비 우선으로, 엣지는 위 순서대로 탐색. (단계 수, 간접 연결 수) 쌍이 엄밀히 더 작을 때만 기존 경로를 바꾸므로 같은 경로가 여럿이면 먼저 찾은 쪽
- 촌수 목록: 단계 수, 간접 연결 수, 커맨드 순서
- 영향 범위: 종류(new, dir, ind, data), 단계 수, 커맨드 순서
- 검색: 보정한 점수 × 100을 반올림한 정수가 높은 순, 같으면 함수 순서. 상위 6개이고 0점은 빼고 보임. 점수 계산은 BUILD-GUIDE 2.5와 `crates/atlas-engine/src/search.rs`. 덧셈, 곱셈, 나눗셈만 쓰고 로그도 직접 계산하므로 다른 언어 구현도 같은 순서로 계산하면 같은 값이 나옴
- 테스트 선택: 진입 함수에서 가장 가까운 바뀐 함수(단계 수 기준). 같으면 진입 함수 순서, 그다음 바뀐 함수 순서(추가되거나 수정된 함수를 함수 순서대로. 삭제된 함수는 테스트 선택에 쓰지 않음). 바뀐 함수에 닿지 않으면 결합 묶음 순서대로, 진입 함수가 닿는 바뀌지 않은 결합 함수
- 테스트 선택 이유와 판정 규칙은 문장 없이 값으로 나옴: 이유 `{kind: new}`, `{kind: call, fn, d}`, `{kind: data, group, fn}`, 규칙 `{id: deps | coupling | hub | dyn, level, hit, evidence}`. 문장은 뷰어가 만듦

## 11. 상태 차트 (statechart)

TLA+ 명세의 상태 그래프와 그 action을 구현하는 함수. `repo-atlas build --statechart <폴더>`가 statechart 산출물과 trace.json에서 만듦(BUILD-GUIDE 4장). 이 필드가 없는 데이터는 읽기, 검사, 패킹, 엔진 결과가 이 필드가 생기기 전과 같음.

`{name, variables?, states, transitions, actions, invariants?, bug?}`

| 필드 | 필수 | 내용 |
|---|---|---|
| `name` | 필수 | 명세 이름. SPEC.tla의 `MODULE` 이름 |
| `variables` | 선택 | `[{name, maps?}]`. 상태 변수와 그 상태를 담는 코드(필드, enum 등 사람이 읽는 문장) |
| `states` | 필수 | `[{id, label, init?}]`. `id`는 graph.dot의 노드 이름(TLC 지문). 숫자로만 된 id도 허용. `label`은 변수 값을 한 줄에 하나씩. `init: true`는 시작 상태 |
| `transitions` | 필수 | `[{from, to, action}]`. 상태 id 둘과 action 이름 |
| `actions` | 필수 | `[{name, functions, note?}]`. 명세의 action 전부를 명세 순서로. `functions`는 구현 함수 `id` 목록이고 비어 있을 수 있음 |
| `invariants` | 선택 | `[{name, functions?, tests?}]`. 규칙(INVARIANT)과 그 규칙을 지키는 검사 함수 `id`, 테스트 이름(`tests[].name`) |
| `bug` | 선택 | `{invariant?, states, actions}`. report.md의 버그 경로. `states`가 `actions`보다 하나 많고, `i`번째 단계는 `states[i]`에서 `actions[i]`로 `states[i+1]`에 가는 전이 |

- 함수 `id`는 어느 스냅샷에든 있었던 함수면 됨. 마지막 스냅샷에서 삭제된 함수는 화면에서 줄을 그어 보이고, 보고에서 `missing`으로 나옴
- 상태 id는 `id_numeric` 검사 대상이 아님. 뷰어는 상태를 배열 순서로만 다룸

검사 (8장 표의 상태 차트 행)

| 코드 | 뜻 |
|---|---|
| `sc_state_duplicate` | 같은 상태 id가 둘 |
| `sc_state_unknown` | 전이가 `states`에 없는 상태를 가리킴 |
| `sc_action_duplicate` | 같은 action 이름이 둘 |
| `sc_action_unknown` | 전이의 action이 `actions`에 없음 |
| `sc_fn_unknown` | action이나 규칙의 함수 id가 어느 스냅샷에도 없음 |
| `sc_test_unknown` | 규칙의 테스트 이름이 `tests`에 없음 |
| `sc_bug_invalid` | 버그 경로의 규칙이 `invariants`에 없음, 상태 수가 action 수보다 하나 많지 않음, 없는 상태, 전이에 없는 단계 |
| `sc_init_missing` (경고) | 시작 상태가 없음. 화면은 첫 상태를 시작으로 봄 |
| `sc_action_unmapped` (경고) | 구현 함수가 없는 action |

엔진의 보고(`atlas_engine::chart_report`, `build --report`의 `statechart`)는 마지막 스냅샷 기준으로 `{name, states, transitions, actions, invariants, bugSteps?, unmapped, unused, unchecked, offPath}`. `unmapped`는 구현 함수가 없는 action, `unused`는 전이가 없는 action, `unchecked`는 검사 함수도 테스트도 없는 규칙, `offPath`는 구현 함수 중 어느 커맨드에서도 닿지 않는 것(촌수 목록이 빈 함수, `functions`)이나 마지막 스냅샷에 없는 것(`missing`)이 있는 action. 목록은 모두 데이터 순서.

## 12. 개인 작업 공간 delta (repo-atlas-delta/1)

공용 기준 데이터(야간 빌드 등) 위에 한 사람의 작업 트리 변경만 얹는 파일. Rust와 C/C++ 데이터에서 만든다(기준 데이터의 `repo.lang`을 따르고, 다른 언어의 데이터면 `update는 Rust와 C/C++ 데이터만 지원합니다`로 멈춤). 기준 데이터는 그대로 두고 `repo-atlas mcp <기준 파일> --delta <delta.json>`이 메모리에서 합쳐 답함. atlas-data가 아니므로 `validate`, `pack`, 뷰어는 읽지 않음.

만드는 법: `repo-atlas update <기준 파일> <저장소> --out <delta.json> [--compile-commands <파일>] [--cache-dir <폴더>] [--changed-files <파일|->] [--label <이름>] [--jobs <N>] [--config <atlas.toml>] [--symlinks keep|resolve] [--include-root <폴더>]… [--path-map <from=to>]… [--overlay <폴더>] [--clang-resource-dir <폴더>] [--no-ir]`

- C/C++: 작업 트리를 파싱 캐시로 전체 빌드해(바뀌지 않은 번역 단위는 캐시에서 옴) 기준과 비교함. 빌드 옵션은 기준을 만든 `build`와 같게 줌. 캐시 폴더 기본값도 `build`와 같음. `--compile-commands`, `--cache-dir`, `--jobs`, `--symlinks`, `--include-root`, `--path-map`, `--overlay`, `--clang-resource-dir`는 C/C++ 데이터에만 쓰임
- Rust: 작업 트리를 `build`와 같은 방법(rust-analyzer 색인과 추출)으로 스냅샷 하나로 만들어 기준과 비교함. cargo feature는 기준 데이터의 `index`를 따름
- `--no-ir`: LLVM IR 2차 컴파일(Mono-IR)을 건너뜀. 기준 데이터를 만든 `build`와 같은 값으로 줌(기준이 `build --no-ir`이면 `update --no-ir`, 아니면 없이). IR이 있고 없음에 따라 간접 호출의 엣지가 달라지므로, 값이 다르면 그 차이가 작업 트리의 변경처럼 delta에 들어감
- `--changed-files`: 바꾼 파일 목록(한 줄에 하나, 빈 줄과 `#` 줄은 건너뜀, `\`는 `/`로, 앞의 `./`는 뗌). 비교 범위를 줄이지 않고, 색인된 함수가 없는 파일(컴파일 명령에 없는 소스, 문서 등)을 stderr에 `WARN`으로 알릴 뿐
- 파일은 옆의 임시 파일(`<out>.tmp.<pid>`)에 쓴 뒤 이름을 바꿔 넣으므로 읽는 쪽이 반쯤 쓰인 파일을 보지 않음
- 출력: delta 경로, 캐시 적중과 파싱 수(C/C++), `functionsChanged`, `functionsRemoved`, `edgeSourcesChanged`, 걸린 시간
- 기준이 `noCode: true`면 옵션 없이도 작업 트리 쪽을 같은 방법으로 본문 없이 만들어 비교함(18장). 그래서 바뀌지 않은 함수는 delta에 들어가지 않고, delta의 함수 레코드에도 본문이 없음

| 필드 | 필수 | 내용 |
|---|---|---|
| `schema` | 필수 | `"repo-atlas-delta/1"` |
| `base` | 필수 | 이 delta가 만들어진 기준: `{snapshotId?, functions, edges}`. `snapshotId`는 기준의 `snapshot.id`(있을 때), `functions`와 `edges`는 기준 `base`의 함수 수와 엣지 수 |
| `label` | 선택 | `update --label`에 준 이름 |
| `crates` | 선택 | 타깃 목록이 달라졌을 때 그 전체 |
| `functions` | 선택 | 추가되거나 바뀐 함수의 레코드 전체 (3장 형식) |
| `removed` | 선택 | 없어진 함수의 `id` 목록 |
| `edges` | 선택 | `{호출자 id: [엣지]}`. 나가는 엣지가 달라진 함수마다 그 함수의 나가는 엣지 전체(4장 형식)로 바꿈. 빈 배열이면 전부 없앰 |
| `commands` | 선택 | 커맨드 목록이 달라졌을 때 그 전체 |
| `refs` | 선택 | 참조 색인(17장)이 기준과 달라졌을 때 그 전체. 기준의 `refs`를 통째로 바꾸고, 빈 색인이면 기준의 것을 없앰 |
| `tests` | 선택 | 최상위 `tests`(7장의 테스트 레코드 목록)가 기준과 달라졌을 때 그 전체. 기준의 `tests`를 통째로 바꾸고, 빈 목록이면 기준의 것을 없앰. 없으면 기준의 `tests` 그대로. v0.3.5에서 더함 |
| `fileHashes` | 선택 | 최상위 `fileHashes`가 기준과 달라졌을 때 그 전체. 기준의 것을 통째로 바꾸고, 빈 객체면 기준의 것을 없앰. 없으면 기준의 것 그대로. v0.3.12에서 더함 |

기준에 `commits`가 있으면 delta는 마지막 커밋의 스냅샷과 비교한 것이고, `base.functions`와 `base.edges`도 그 스냅샷의 수. 적용한 결과는 그 스냅샷 하나(`commits` 없음, `base.commit`은 마지막 커밋)에 delta를 얹은 것.

모르는 필드가 있으면 읽지 않음. 비어 있는 선택 필드는 쓰지 않음. 그래서 `tests`가 든 delta는 v0.3.5 이상의 repo-atlas만 읽고, v0.3.4 이하는 그 delta를 거부함(`tests`가 없는 delta는 어느 판이든 읽음).

**MCP에서**: `--delta`를 준 서버는 모든 답의 `snapshot.overlay`에 상태를 적음

| 상태 | `snapshot.overlay` | 답의 근거 |
|---|---|---|
| delta 파일이 아직 없음 | 없음 | 기준 |
| `base`가 읽은 기준과 맞음 | `{applied: true, label?, functionsChanged, functionsRemoved, edgeSourcesChanged}` | 기준에 delta를 얹은 것 |
| `base`가 맞지 않음 (기준이 새로 만들어짐 등) | `{applied: false, reason}` | 기준. `update`를 다시 돌려야 함 |

- 기준 파일과 delta 파일 모두 `tools/call`마다 수정 시각과 크기를 보고, 바뀌었거나 생기거나 없어졌으면 다시 읽음
- delta가 JSON이 아니거나 형식이 다르면(쓰는 도중 등) 그 호출만 `isError: true`로 답하고, 그 전에 읽은 상태를 그대로 둠. 파일이 고쳐지면 다음 호출부터 다시 읽음
- `--delta`를 주지 않은 서버의 답은 전과 같음 (`overlay` 없음)

## 13. 공개 접점 (surfaces)

호출 그래프의 커맨드(`base.commands`)로는 안 잡히는, 저장소 밖에서 이름으로 쓰는 계약. 함수를 고치면 어떤 이름이 영향을 받는지 답하는 데 씀. 최상위 `surfaces`는 `PublicSurface` 레코드의 배열이고, 히스토리가 있어도 마지막 스냅샷 하나의 목록임.

**레코드** `{kind, name, handlers?, reg?, detail?}`

| 필드 | 필수 | 내용 |
|---|---|---|
| `kind` | 필수 | 접점의 종류: `tcl_command`(Tcl 커맨드), `app_var`(앱 변수), `message`(메시지) |
| `name` | 필수 | 밖에서 쓰는 이름: 커맨드 이름, 변수 이름, 메시지 식별자 |
| `handlers` | 선택 | 이 접점에 묶인 함수 `id` 목록: 커맨드 핸들러, 변수의 write_check 콜백과 읽는 함수, 메시지를 내는 함수. 비어 있으면 쓰지 않음 |
| `reg` | 선택 | 등록하거나 정의한 위치 `파일:줄`. 알 때만 |
| `detail` | 선택 | 사람이 읽는 설명(역할, 등록 문맥 등) |

- 모르는 필드가 있으면 읽지 않음(`field_unknown`, 8장)
- `atlas_impact`는 바꾸는 함수에서 호출자를 거슬러 올라가 닿는 `handlers`를 찾고, 그 접점을 `{kind, name, reg?, viaHandler}`로 답함. `viaHandler`는 닿은 핸들러 함수의 `id`

## 14. 커버리지 사이드카 (repo-atlas-coverage/1)

테스트가 실행 중에 실제로 지나간 함수를 담는 별도 파일. 정적 호출 그래프의 `tests[].entry`가 놓치는 런타임 호출을 보정하는 데 씀(7장). atlas-data가 아니므로 atlas-data 파일에 넣지 않고, `validate`, `pack`, 뷰어는 읽지 않음.

| 필드 | 필수 | 내용 |
|---|---|---|
| `schema` | 필수 | `"repo-atlas-coverage/1"`. 다르면 읽지 않음 |
| `source` | 선택 | 어디서 온 커버리지인지(도구 이름, 실행 이름 등) |
| `symbols` | 선택 | 함수 `id`(또는 USR `symbol`)를 겹치지 않게 모은 표. 없으면 빈 목록 |
| `tests` | 선택 | 테스트마다 `{id, name?, kind?, symbolIndices, mappedFiles?}`. `symbolIndices`는 그 테스트가 지나간 함수의 `symbols` 안 위치(0부터). `mappedFiles`(v0.9.0)는 그 테스트와 짝지어졌을 뿐인 파일. 없으면 빈 목록 |
| `observedFiles` | 선택 | 커버리지에 기록이 있는 atlas의 파일. v0.9.0에서 더함 |
| `unmappedFiles` | 선택 | 함수에 맞추지 못한 기록이 있는 파일. 모두 `observedFiles`에도 있음. v0.9.0에서 더함 |
| `measuredZeroSymbols` | 선택 | 쟀지만 한 번도 실행되지 않은 함수. `symbols`에는 실행된 함수만 있음. v0.9.0에서 더함 |
| `stats` | 선택 | 만들 때의 집계: `{totalRecords, mappedRecords, unmappedRecords, unmappedSample?, ambiguousRecords?, ambiguousSample?}`. `unmappedSample`은 함수에 맞추지 못한 기록 몇 개. `ambiguousRecords`(여러 함수에 맞은 기록, 0이면 쓰지 않음)와 `ambiguousSample`은 v0.9.0에서 더했고 `unmappedRecords`의 일부라 따로 더하지 않음 |

```json
{
  "schema": "repo-atlas-coverage/1",
  "source": "llvm-cov",
  "symbols": ["app::parse", "c:@S@Widget@F@predict#I#1"],
  "tests": [
    {"id": "app::tests::parse_ok", "name": "parse_ok", "kind": "unit", "symbolIndices": [0]},
    {"id": "widget_predict", "symbolIndices": [0, 1]}
  ],
  "stats": {"totalRecords": 3, "mappedRecords": 3, "unmappedRecords": 0}
}
```

- 함수 이름을 테스트마다 되풀이하지 않고 `symbols` 표의 위치로 적어, 테스트와 함수가 많아도 파일이 작음
- `symbolIndices`에 `symbols` 길이 이상인 값이 있으면 파일 전체를 읽지 않음. 모르는 필드가 있어도 읽지 않음
- 엔진의 `tests_for`와 `impact`가 받아, 정적으로 찾은 테스트와 합침. 테스트의 `source`는 `static`(호출 그래프만), `coverage`(사이드카만), `static+coverage`(둘 다), `file_map`(`mappedFiles`뿐)
- `file_map`은 실행했다는 증거가 아님(v0.9.0): 목록과 `counts.total`, `counts.fileMap`에는 들지만 `atlas_impact`의 `no_tests` 위험 점수를 없애지 않음. `atlas-harness`도 이 테스트를 선택 테스트(`Pack.tests`)로 돌리거나 `confidence: high`의 근거로 쓰지 않음
- MCP `atlas_tests_for`와 `atlas_impact`의 `hasCoverageSidecar`는 사이드카를 읽어 답했는지를 말함. `false`면 답은 정적 도달만 본 것
- 테스트가 없으면 두 도구의 답에 `zeroTestsReason`이 붙음(v0.9.0). 테스트가 있으면 없음

| `zeroTestsReason` | 뜻 |
|---|---|
| `measured_zero` | 쟀고 실행 횟수가 0 |
| `out_of_scope` | 커버리지가 그 파일을 재지 않음 |
| `unmapped` | 그 파일의 기록을 함수에 맞추지 못함. 사이드카가 없으면 시작 함수를 모르는 테스트가 있음 |
| `no_coverage` | 파일이나 저장소에 테스트 정보는 있지만 이 함수에 닿은 기록이 없음 |
| `none` | 테스트 정보가 없음 |

**만드는 법**: `repo-atlas ingest-coverage <atlas 파일> [--test <ID=PATH>]… [--input <파일|폴더>] [--format auto|json|llvm-cov|lcov] [--strip-prefix <앞부분>]… -o <coverage.json>`

- `--test <ID=PATH>`: 테스트 `ID` 하나가 지나간 곳을 담은 커버리지 파일. 테스트마다 되풀이함
- `--input`: 여러 테스트를 담은 일반 JSON이나 llvm-cov JSON 파일, LCOV 파일, 또는 그런 파일(`*.json`, `*.info`, `*.lcov`)을 모은 폴더
- `lcov`(v0.9.0): `SF:` 구역마다 `FNDA:`의 횟수로, 없으면 함수 범위의 `DA:` 줄로 실행 여부를 정함. 테스트 이름은 `TN:`, 없으면 `--test`의 ID나 파일 이름. 함수는 그 `SF:` 파일에서만 찾고, atlas에 없는 파일의 함수는 이름이 같은 것이 있어도 맞추지 않음
- 일반 JSON의 `{"tests":[{"id":"…","functions":[…],"files":["src/a.cc"]}]}`에서 `files`는 `mappedFiles`가 되고 `symbols`에는 들지 않음(v0.9.0)
- `--format`: 입력 형식. `auto`(기본)는 입력을 보고 정함
- `--strip-prefix`: 입력의 파일 경로에서 떼어 낼 앞부분(커버리지를 돌린 머신의 체크아웃 경로 등). 남은 경로를 atlas의 저장소 기준 경로와 맞춤. 여러 번 쓸 수 있음
- stdout에 요약 JSON을 씀

**MCP에서**: `repo-atlas mcp <파일> --coverage <coverage.json>`

- `atlas_tests_for`와 `atlas_impact`가 사이드카의 테스트를 정적 도달과 합쳐 답함
- 두 도구를 부를 때마다 파일의 수정 시각과 크기를 보고, 바뀌었으면 다시 읽음. 파일이 없으면(아직 안 만들었거나 지움) 사이드카 없이 답함
- 파일을 읽거나 해석하지 못하면(쓰는 도중, 형식이 다름 등) 두 도구는 `isError: true`로 답하고, 그 전에 읽은 사이드카는 버리지 않음. 파일이 고쳐지면 다음 호출부터 다시 읽음. 다른 도구의 답은 영향이 없음

## 15. 지표 사이드카 (repo-atlas-metrics/1)

함수별 프로파일(CPU 비율, 샘플 수)과 파일별 변경 이력(커밋, 바뀐 줄, 작성자, OWNERS)을 담는 별도 파일. MCP `atlas_hotspots`가 정적 지표(복잡도, fan-in, fan-out)와 함께 점수에 씀(16장). atlas-data가 아니므로 `validate`, `pack`, 뷰어는 읽지 않음.

| 필드 | 필수 | 내용 |
|---|---|---|
| `schema` | 필수 | `"repo-atlas-metrics/1"`. 다르면 읽지 않음 |
| `profileSource` | 선택 | CPU 프로파일이 어디서 왔는지(`perf`, `folded`, `firefox`, `json`, `dhat` 등) |
| `memorySource` | 선택 | 힙 메모리 프로파일이 어디서 왔는지(`dhat`). v0.5.0에서 더함 |
| `historySource` | 선택 | 이력이 어디서 왔는지(`git`, `p4`, `json` 등) |
| `historyGranularity` | 선택 | `history`의 단위. 지금은 `"file"`뿐: `git log --numstat`과 `p4 filelog`는 파일 단위로만 알려 줌 |
| `profile` | 선택 | `{함수 id: {selfPct, externalSelfPct?, externalCallees?, totalPct?, samples?, ambiguous?}}`. `selfPct`는 그 함수 자신의 CPU(시간) 비율(0–100, 없으면 0), `totalPct`는 그 함수가 부른 함수까지 넣은 비율, `externalSelfPct`(v0.9.0)는 atlas에 없는 리프(표준 라이브러리 등)의 비율을 스택에서 가장 가까운 atlas 함수에 준 것(0이면 쓰지 않음), `externalCallees`(v0.10.0)는 `folded`·`perf-script` 입력에서 그 외부 리프의 상위 3개 정규화 심볼과 비율 `[{symbol, pct}]`(비어 있으면 쓰지 않음), `samples`는 샘플 수. `dhat`만 넣었을 때는 하위 호환을 위해 `profile`에도 할당 비율(`selfPct`, `totalPct`, `samples`)을 함께 씀. `ambiguous: true`는 파일이나 오버로드를 가리지 못하고 이름만으로 맞췄다는 뜻(`perf report --stdio` 등) |
| `memory` | 선택 | `{함수 id: {allocBytes, allocPct, totalAllocPct?, peakLiveBytes?, peakLivePct?, blocks?, ambiguous?}}`. DHAT(`dhat-rs`·Valgrind DHAT)의 직접 할당 바이트·비율, 스택 포함 누적 할당 비율(`totalAllocPct`), 전역 힙 피크 시점 생존 바이트·비율(`peakLiveBytes`, `peakLivePct`), 할당 블록 수. v0.5.0에서 더함 |
| `history` | 선택 | `{저장소 기준 파일 경로: {commits, linesAdded?, linesDeleted?, authors?, lastChanged?, owners?}}`. 그 파일을 바꾼 커밋 수(필수), 더하고 뺀 줄 수, 작성자 수(없으면 0), 마지막으로 바뀐 때, 그 파일에 적용되는 OWNERS 목록 |
| `profileStats`, `memoryStats`, `historyStats` | 선택 | 만들 때의 집계: `{totalRecords, mappedRecords, unmappedRecords, ambiguousRecords?, unmappedSample?, ambiguousSample?}`. `ambiguousRecords`(0이면 쓰지 않음)는 여러 함수에 맞아 어느 쪽에도 주지 않은 기록의 수, `ambiguousSample`은 그 예(둘 다 v0.8.0). 14장과 달리 `unmappedRecords`에 들지 않아 세 수의 합이 `totalRecords` (`memoryStats`는 v0.5.0에서 더함) |

```json
{
  "schema": "repo-atlas-metrics/1",
  "profileSource": "perf",
  "historySource": "git",
  "historyGranularity": "file",
  "profile": {
    "db::Table::flush": {"selfPct": 12.5, "totalPct": 31.0, "samples": 1250},
    "db::Table::scan": {"selfPct": 4.0, "ambiguous": true}
  },
  "history": {
    "src/db/table.cc": {"commits": 42, "linesAdded": 1200, "linesDeleted": 640, "authors": 7,
                        "lastChanged": "2026-11-30", "owners": ["alice", "storage-team"]}
  },
  "profileStats": {"totalRecords": 310, "mappedRecords": 287, "unmappedRecords": 23, "unmappedSample": ["__libc_start_main"]},
  "historyStats": {"totalRecords": 96, "mappedRecords": 90, "unmappedRecords": 6}
}
```

- 모르는 필드가 어디에든 있으면 파일 전체를 읽지 않음. 비어 있는 선택 필드는 쓰지 않음
- 판 사이의 호환: v0.8은 v0.7이 만든 파일을 그대로 읽음. 거꾸로 `ambiguousRecords`가 0보다 큰 파일은 v0.7 이하가 모르는 필드로 보고 거부하므로 v0.8 이상으로 읽어야 함. 0이면 두 필드를 쓰지 않으므로 v0.7도 읽음. `externalSelfPct`가 있는 파일은 v0.9 이상으로, `externalCallees`가 있는 파일은 `deny_unknown_fields` 때문에 v0.10.0 이상으로 읽어야 함(비어 있으면 생략)
- **이력은 파일 단위**(`historyGranularity: "file"`): 한 파일의 함수는 모두 그 파일의 churn, 작성자, OWNERS를 나눠 가짐. 어느 파일이 자주 바뀌는지는 알려 주지만, 그 안의 어느 함수가 바뀌었는지는 알려 주지 않음
- `profile`과 `history`는 따로 만들어 한 파일에 합칠 수 있음(`--merge`)

**만드는 법**

- `repo-atlas ingest-profile <atlas 파일> --input <파일>… [--format auto|json|perf|perf-script|folded|dhat|firefox] [--strip-prefix <앞부분>]… [--root <함수 또는 커맨드>]… [--root-if-stacks <함수 또는 커맨드>]… [--merge <metrics.json>] -o <metrics.json>`: 프로파일을 atlas 함수에 맞춰 `profile`/`profileSource`/`profileStats`(CPU) 또는 `memory`/`memorySource`/`memoryStats`(DHAT 힙)를 씀. `--input`은 여러 번 줄 수 있으며(gzip 지원) 같은 채널의 여러 입력은 같은 비중으로 평균함(CPU 몫의 합이 100%를 넘는 입력은 먼저 100%로 줄임). `perf`는 `perf report --stdio` 또는 `perf script` 출력(`perf-script`는 `perf script`만), `--root`는 그 함수나 커맨드 아래의 호출 스택만 집계(`folded`·`perf script`·`firefox`·`dhat`). 여러 번 주면 스택마다 가장 바깥쪽 것에서 한 번 자름(v0.8.0). `--root-if-stacks`는 스택이 없는 입력에서 오류 대신 무시되고 `--root`와 함께 쓸 수 없음, `folded`는 한 줄이 `바깥;안쪽;리프 샘플수`인 folded stacks(`inferno-collapse-*`, `cargo flamegraph`의 중간 출력 등), `firefox`는 `samply` 등이 쓰는 Firefox Profiler JSON, `dhat`은 `dhat-rs`·Valgrind DHAT JSON
  - Rust 심볼은 끝의 해시(`::h…`)와 클로저(`::{{closure}}`)를 떼어 바깥 함수에 맞추고, `<T as Trait>::f`는 `T::f`로 맞춤
  - `클래스::이름`처럼 한정된 이름은 끝 이름만 같은 함수에 맞추지 않음. 여러 함수에 맞으면 어느 쪽에도 주지 않고 `ambiguousRecords`와 `ambiguousSample`에 셈(v0.8.0)
  - `folded`·`firefox`: 리프 프레임에 `selfPct`와 `samples`를 주고, `totalPct`는 스택에 그 함수가 몇 번 나오든(재귀, 클로저) 스택마다 한 번만 더함. `profileStats`의 레코드는 서로 다른 프레임 하나씩
  - `externalSelfPct`(v0.9.0) · `externalCallees`(v0.10.0): 맞는 함수가 없는 리프만 올려 줌. 여러 함수에 맞은(`ambiguous`) 리프나 그런 프레임을 사이에 둔 리프는 주지 않음. 모든 함수의 `selfPct`와 `externalSelfPct`를 더해도 100을 넘지 않음. `folded`와 `perf-script`에서는 같은 호출자에 귀속된 외부 리프 심볼을 정규화(템플릿 축약, 최대 120B UTF-8 안전 절단)해 다중 입력 평균 뒤 상위 3개를 `externalCallees`에 기록함(`firefox`는 미매핑 프레임을 `selfPct`로 귀속하므로 채우지 않음)
  - `dhat`: 할당 지점의 리프는 표준 라이브러리이므로, 리프에서 거슬러 올라가 처음 나오는 atlas 함수에 `allocBytes`/`allocPct`/`peakLiveBytes`/`blocks`를 주고, 스택 전체에 `totalAllocPct`를 집계함. `profile`이 비어 있거나 이전 `dhat` 값만 있으면 하위 호환을 위해 `profile`에도 미러링함
- `repo-atlas ingest-history <atlas 파일> --input <파일> [--format auto|json|git|p4] [--strip-prefix <앞부분>]… [--owners-root <폴더>] [--merge <metrics.json>] -o <metrics.json>`: 파일별 변경 이력을 `history`, `historySource`, `historyGranularity`, `historyStats`로 씀. `--input`은 실제 파일 경로(stdin `-` 미지원). `git`은 `git log --numstat` 출력, `p4`는 `p4 filelog` 출력(리비전 수·고유 작성자 수·최근 날짜를 읽고 증감 줄 수는 0), `json`은 배열 또는 `{"files": [{"file": "src/a.cc", "commits": 3, "linesAdded": 10, "linesDeleted": 2, "authors": 2, "lastChanged": "2026-12-01", "owners": ["alice"]}]}`(필수 `file`·`commits`, 나머지 선택). `--owners-root`를 주면 `owners`가 비어 있는 파일에 폴더별 `OWNERS` 파일을 찾아 채움
- `--merge <metrics.json>`: 이미 있는 지표 사이드카에 합쳐 씀. `ingest-profile`은 그 파일의 이력을, `ingest-history`는 프로파일을 그대로 둠
- `--format`과 `--strip-prefix`는 14장의 `ingest-coverage`와 같음. stdout에 요약 JSON을 씀

**MCP에서**: `repo-atlas mcp <파일> --metrics <metrics.json>`

- `atlas_hotspots`가 읽음. 답의 `hasProfile`과 `hasHistory`는 사이드카에 `profile`과 `history`가 있는지, `historyGranularity`는 사이드카의 값(있을 때만)
- 다시 읽기와 오류는 14장의 `--coverage`와 같음: 부를 때마다 수정 시각과 크기를 보고, 파일이 없으면 사이드카 없이(정적 지표만으로) 답하고, 읽지 못하는 동안 `atlas_hotspots`는 `isError: true`

## 16. MCP 서버 (repo-atlas mcp)

`repo-atlas mcp <파일> [--report <report.json>] [--delta <delta.json>] [--coverage <coverage.json>] [--metrics <metrics.json>] [--repo <폴더>]`은 한 스냅샷의 호출 그래프를 stdio MCP 서버(한 줄에 JSON-RPC 메시지 하나)로 답함. 도구는 모두 읽기 전용이고 프로토콜 `2025-03-26`에서는 `annotations.readOnlyHint: true`가 붙음. atlas 파일과 `--delta`(12장) 파일은 `tools/call`마다, `--coverage`(14장)와 `--metrics`(15장) 파일은 그것을 쓰는 도구를 부를 때마다 수정 시각과 크기를 보고 바뀌었으면 다시 읽음.

| 도구 | 답하는 것 |
|---|---|
| `atlas_search` | 이름, 요약, 키워드로 찾은 함수(최대 6개) |
| `atlas_trace` | 한 함수 또는 여러 함수(`targets`)의 호출자와 피호출자(엣지마다 종류, 조건, 호출 지점), 또는 커맨드에서 그 함수까지의 경로 |
| `atlas_path` | 한 함수에서 다른 함수까지의 가장 짧은 호출 경로와 그 길의 분기 조건 |
| `atlas_symbol` | 한 함수의 레코드: 시그니처, 위치, 재정의 관계, 풀리지 않은 호출 수 |
| `atlas_graph_diff` | 다른 atlas 파일과의 호출 그래프 차이 |
| `atlas_coverage` | 그래프 합계와 빌드 보고서의 풀리지 않은 호출 |
| `atlas_impact` | 한 함수를 바꿀 때 닿는 호출자, 커맨드, 공개 접점(13장), 테스트(`--coverage`면 사이드카 포함)와 위험 점수 |
| `atlas_tests_for` | 한 함수에 닿는 테스트: 정적 도달과 커버리지 사이드카(14장) |
| `atlas_hotspots` | 먼저 리팩터링할 함수 순위: 정적 복잡도, fan-in, fan-out과 지표 사이드카(15장)의 프로파일, 변경 이력을 가중 합한 점수 |
| `atlas_refs` | 호출이 아닌 C/C++ 저장소 심볼 하나(타입, 필드, 전역 변수, 열거자, 매크로)를 참조하는 함수 (17장) |
| `atlas_smells` | 구조에서 드러나는 코드 스멜 아홉 가지: 너무 큰 함수, 허브, 모듈 순환, 중복 본문, 닿지 않는 함수, 전역 상태, 함수를 건너 겹친 루프, 루프 안의 할당·락·파일 I/O, 되풀이하거나 결과를 버리는 호출 |

**`atlas_trace`**

- 인자: `target`(함수 id, USR, 하나뿐인 이름) 또는 `targets`(그런 문자열의 배열) 중 하나, `direction`(`both`(기본), `inbound`, `outbound`), `command`(`target`과만), `direct_only`, `file_prefix`(상대 끝이 이 경로 아래 파일인 엣지만), `compact`, `offset`, `limit`(기본 50). `target`과 `targets`를 함께 주거나 둘 다 없거나, `command`를 `targets`나 `direction`과 함께 주면 JSON-RPC 오류 `-32602`
- 한 함수: `inbound`와 `outbound`에 `direct`, `inferred`(거르기 전 수), `total`(`direct_only`와 `file_prefix`로 거른 뒤의 수)과 `edges`(그 페이지). `outbound`에는 `completeness`와 `unresolvedCalls`, `indirectCalls`, `unindexedCalls`, `externalCalls`(데이터에 있을 때), `partial: true`가 붙고, `direction: "inbound"`면 같은 것이 `target.outboundCompleteness`에 붙음
- 여러 함수(`mode: "batch_neighbors"`): `targets`(찾은 함수마다 `outbound`에 위의 완전성), `notFound`(못 찾은 이름, 있을 때만), `hasIncomplete`(완전성이 `lower_bound`인 대상이 있는지), 방향마다 `total`(이웃 수), `edgeTotal`(거른 뒤의 엣지 수)과 `items`. `items`의 행은 이웃 하나 `{neighbor, viaTargets, edges}`이고 `(파일, 줄, id)` 순. 엣지에서는 이웃 쪽 끝(`inbound`는 `from`, `outbound`는 `to`)을 빼고 대상 쪽 끝을 남김. 같은 대상을 두 번 주면 한 번만 셈
- `compact: true`: 머리글의 `project`, `lang`, `scope`, 함수의 `crate`, 엣지의 `ctx`, `candidates`, 호출 지점의 `col`, `loopDepth`를 뺌. `cond`, `sites[].line`, `sites[].cond`, `via`, `conf`, 완전성과 수, `partial`, `hasIncomplete`, `freshness`는 남김
- 경로의 함수(`steps`)와 여러 함수의 `neighbor`는 완전성이 `exact_within_scope`가 아니면 `completeness`와 0보다 큰 수, `partial: true`를 함께 보임

**`atlas_path`**

- 인자: `from`, `to`(필수. `atlas_trace`의 `target`과 같은 형식), `direct_only`, `compact`
- 답: `from`, `to`(함수), `reachable`, `steps`(경로의 함수, `from`과 `to`가 같으면 하나), `edges`, 경로가 있으면 `hops`(엣지 수), `conditionKind: "static_syntax"`, `conditions`. `direct_only`로 경로가 없으면 `reachableWithInferred`. 한쪽을 못 찾으면 `found: false`와 `missingEnd`(`from` 또는 `to`), 이름이 겹치면 `isError: true`로 후보를 적음
- `conditions`의 행: `{step, from, to, file, line, cond, scope}`. `scope: "all_sites"`는 엣지의 `cond`(`line`은 첫 호출 지점), `scope: "site"`는 그 지점의 `sites[].cond`가 엣지의 `cond`와 다를 때. 조건은 소스의 글자라서 경로가 실제로 지나갈 수 있다는 뜻은 아님. `compact`면 `conditions`는 빼고 엣지의 `cond`와 `sites[].cond`만 남김
- 호출 문맥(`ctx`)이 있는 그래프에서는 `from`을 문맥 없이 시작하고, 길에서 들어간 문맥을 따름

**`--repo <폴더>`**

- 기본 스냅샷의 지금 소스 폴더. 서버를 띄울 때 그 경로를 정규화하고, 없거나 폴더가 아니면 시작하지 않음
- `atlas_search`, `atlas_trace`, `atlas_path`, `atlas_symbol`의 함수와 `atlas_refs`의 행에 `freshness`가 붙음: 그 파일의 지금 바이트가 `fileHashes`의 해시와 같으면 `unchanged`, 다르면 `modified`, 해시가 없거나 파일이 없거나 경로가 폴더 밖(`..`, 절대 경로, 밖을 가리키는 링크나 junction)이면 `unknown`
- 부를 때마다 파일을 다시 읽고(한 번의 호출 안에서는 파일마다 한 번), 호출 사이에 기억하지 않음. `--repo`가 없으면 `freshness`도 없음

**`atlas_hotspots`**

- 인자(모두 선택): `scope_prefix`(이 경로 아래 파일의 함수만), `crate`(한 crate만), `min_lines`(이 줄 수 이상인 함수만), `sort_by`(`score`(기본), `complexity`, `fan_in`, `fan_out`, `churn`, `profile`, `lines`), `weights`(`complexity`, `fan_in`, `fan_out`, `churn`, `profile` 중 바꿀 것만 0 이상의 수로. 기본은 0.30, 0.25, 0.15, 0.15, 0.15), `offset`, `limit`(기본 20). 모르는 `sort_by`나 가중치 이름, 음수, 타입이 틀린 값은 JSON-RPC 오류 `-32602`
- 답: `sortBy`, `totalCandidates`(엔진이 본 후보 함수 수), `hasProfile`, `hasHistory`, `historyGranularity`(사이드카에 있을 때만), `total`(순위에 든 행 수), `offset`, `limit`, `hasMore`, `nextOffset`, `hotspots`
- `hotspots`의 행: `{id, name, file, line, crate, score, metrics, profile?, history?, owners?, factors}`. `metrics`는 `{lines, cyclomatic, maxNesting, params, loopDepth, fanIn, fanOut}`(`loopDepth`는 본문에서 가장 깊게 겹친 루프의 수), `profile`과 `history`는 15장의 레코드, `factors`는 점수를 이루는 요소마다 `{name, normalized, weight, contribution}`
- 정적 지표는 atlas-data에 저장하지 않음. 스냅샷을 읽은 뒤 첫 `atlas_hotspots`가 한 번 계산하고, 스냅샷을 다시 읽으면 다시 계산함
- 이력은 파일 단위(15장): 같은 파일의 함수는 `churn`, `history`, `owners`가 같음. 어느 함수가 아니라 어느 파일이 자주 바뀌었는지를 말함

**`atlas_refs`**

- 인자: `target`(필수. 심볼의 `symbol` 키, 한정된 이름 `Foo::bar`, 또는 그 이름을 가진 심볼이 하나뿐일 때의 끝 이름), `kind`(`type`, `field`, `global`, `enumerator`, `macro` 중 하나만), `access`(`all`(기본), `read`, `write`, `may_write`. 필드와 전역 변수를 읽거나, 쓰거나, 쓸 수도 있는 함수만), `file_prefix`(이 경로 아래 파일의 함수만. `counts`도 그 안에서 셈), `offset`, `limit`(기본 50). 모르는 `kind`나 `access`, 빈 `target`, 타입이 틀린 값은 JSON-RPC 오류 `-32602`
- 답: `hasRefs`(데이터에 `refs`가 있는지), `found`, `target`(찾았으면 심볼 레코드 `{symbol, name, kind, file, line}`, 못 찾았으면 준 문자열), `reason`(못 찾았을 때만: `refs`가 없으면 `no_refs_in_atlas`, 있는데 그 심볼이 없으면 `not_in_index`), `counts`(`{total, reads, writes, mayWrites}`), `total`(행 수), `offset`, `limit`, `hasMore`, `nextOffset`, `refs`
- `refs`의 행: 참조하는 함수 `{id, name, file, line, crate, access?, sites?}`. `access`는 `read`, `write`, `may_write` 중 해당하는 것의 목록(값이 아닌 심볼이면 없음), `sites`는 함수 안에서 참조가 있는 줄
- 같은 이름의 심볼이 여럿이면 `isError: true`로 후보마다 `symbol (kind, name, file:line)`을 적어 답함. `symbol`이나 `kind`를 주고 다시 부름
- `hasRefs: false`는 C/C++가 아니거나 `refs`가 생기기 전에 만든 데이터. 호출자와 같이 행은 하한: 색인 밖이나 다른 빌드 설정의 참조는 보이지 않음
- 역색인(심볼에서 함수로)은 저장하지 않음. 스냅샷을 읽은 뒤 첫 `atlas_refs`가 한 번 만들고, 스냅샷이나 `--delta`를 다시 읽으면 다시 만듦

**`atlas_smells`**

- 인자(모두 선택): `kind`(아래 아홉 중 하나만), `scope_prefix`(이 경로 아래 파일의 것만), `crate`(한 crate만), `offset`, `limit`
- 답: `counts`(종류마다 찾은 수), `total`(행 수), `smells`(`offset`, `limit`으로 나눈 행)
- `smells`의 행: `{kind, severity, score, target, file?, line?, crate?, reason, metrics}`. `severity`는 `high`, `medium`, `low`, `target`은 그 스멜이 가리키는 것(함수 id 등), `reason`은 사람용 문장이라 바뀔 수 있고, `metrics`는 그 판정의 근거가 된 수치

| `kind` | 찾는 것 |
|---|---|
| `god_function` | 너무 크고 복잡한 함수 |
| `hub` | 부르는 곳이나 부르는 대상이 아주 많은 함수. 부르는 대상이 없고(`fanOut == 0`) `semLines`(없으면 `lines`)가 5 이하인 작은 리프 함수는 `severity`를 `low`로 낮추고 `metrics.trivialLeaf: true`를 적음(`score`와 `reason`은 그대로) |
| `module_cycle` | 서로를 부르는 모듈의 고리 |
| `duplicate` | 겹치는 함수 묶음. `semHash`와 `semLines`가 있는 C/C++ 함수는 `semLines`가 10 이상일 때만 세고 그 값을 `metrics.activeLines`에 적음: 꺼진 `#ifdef` 분기 탓에 활성 본문이 같아진 스텁이 겹침으로 잡히지 않게 함. `semLines`가 없으면 `lines`가 15 이상인 것 |
| `unreached` | 어느 커맨드에서도 닿지 않는 함수. 근거로 `metrics`에 `commandCount`(그 함수에 닿는 커맨드 수)와 `reachKind`(어떻게 닿지 않는지)를 적음 |
| `global_state` | 여러 함수가 함께 쓰는 전역 상태. `Atlas.refs`(17장)가 있으면 그것을 먼저 쓰고, 없으면 `couplings`(7장)와 `surfaces`의 `app_var`(13장)로 대신함 |
| `nested_loop` | 루프 안에서 직접 부르는(`call`, `conf` 없음) 함수가 자기도 루프를 돌거나 자기를 다시 부르는 곳. 한 단계만 봄. `target`은 부르는 함수, `line`은 그 호출 줄, `metrics`는 `callerLoopDepth`(호출 지점의 `sites[].loopDepth` 중 가장 큰 값), `calleeLoopDepth`(부른 함수의 `loopDepth`, 재귀면 1 이상), `callee`, `callLine`. 두 깊이의 합이 `score`이고 3 이상이면 `high`, 2면 `medium`. 루프는 `for`/`while`/`loop`/`do` 문만 세므로 이터레이터 체인(`.iter().map(…)`)과 중괄호 본문이 없는 Python 루프는 들지 않고, `sites[].loopDepth`가 있는 데이터(Rust, C/C++)에서만 나옴 |
| `loop_hot_op` | 함수 자신의 루프 안에 적힌 힙 할당, 락, 블로킹 파일 I/O. 함수마다 한 행. 엔진이 `Function.code`를 읽어 찾으므로 데이터 형식(`repo-atlas/1`)에 더한 필드가 없고, 본문이 없는 `build --no-code` 데이터에서는 나오지 않음. 언어는 파일 확장자로 정함: `.rs`는 Rust, `.c`, `.cc`, `.cpp`, `.cxx`, `.h`, `.hh`, `.hpp`, `.hxx`는 C/C++, 그 밖은 보지 않음. 찾는 것(주석과 문자열 안은 뺌): Rust는 `alloc`(`.clone(`, `.to_string(`, `.to_owned(`, `format!(`, `vec![`, `Vec::new(`, `Vec::with_capacity(`, `String::new(`, `String::from(`, `Box::new(`), `lock`(`.lock(`, `.try_lock(`), `io`(`File::open(`, `File::create(`, `fs::read(`, `fs::read_to_string(`, `fs::write(`, `OpenOptions::new(`). C/C++는 `alloc`(`malloc(`, `calloc(`, `realloc(`, `strdup(`, 타입 앞의 `new`(placement `new (`는 뺌), `make_shared<`, `make_unique<`), `lock`(`pthread_mutex_lock(`, `pthread_rwlock_rdlock(`, `pthread_rwlock_wrlock(`, `lock_guard<`, `unique_lock<`, `scoped_lock<`, `.lock(`), `io`(`fopen(`, `fread(`, `fwrite(`, `fsync(`, `fdatasync(`). Rust `for`의 머리(`in` 뒤의 식)와 C `for (…)`의 머리는 루프 안으로 치지 않고, `while`의 조건은 침. `line`은 가장 깊은(같으면 가장 앞선) 것의 줄. `metrics`는 `maxLoopDepth`(가장 깊은 것의 루프 수), `count`(찾은 수), `byKind`(`{alloc, lock, io}` 종류별 수), `ops`(깊은 것부터 10개까지 `{kind, op, line, loopDepth}`). `score`는 찾은 것마다 루프 수에 무게(`alloc` 1, `lock`과 `io` 3)를 곱해 더한 값. `maxLoopDepth`가 2 이상이거나 `lock`이나 `io`가 하나라도 있으면 `high`, 아니면 `medium` |
| `redundant_call` | 헛일일 수 있는 직접 호출(v0.8.0). 같은 인자로 다시 부르는데 그 사이에 인자가 바뀐 흔적이 없거나, 20줄 이상이거나 루프가 있는 함수의 반환값을 버리는 곳. 부르는 함수의 본문 글자만 보는 추정이라 `--no-code` 데이터에서는 나오지 않고 호출의 부수 효과는 확인하지 않음. `target`은 부르는 함수, `line`은 첫 해당 호출. `metrics`는 `callee`, `calleeLines`, `calleeLoopDepth`, `repeatedLines`, `discardedLines`. 비싼 함수를 되풀이해 부르면 `medium`, 나머지는 `low` |

- 판정은 스냅샷의 그래프, 함수 본문, 정적 지표(`atlas_hotspots`와 같은 것), `refs`만 보므로 같은 데이터면 같은 답. 사이드카(`--coverage`, `--metrics`)는 읽지 않음
- `unreached`와 `global_state`는 색인한 범위 안에서 본 것: 색인 밖에서 부르거나 참조하는 것은 보이지 않음

**여러 데이터를 한 서버에 (`--data NAME=PATH`)**

`repo-atlas mcp --data main=a.json --data rel=b.json`은 atlas 파일 여럿을 이름 붙은 슬롯으로 한 서버에 올림. `--data`는 되풀이함.

- 모든 도구가 선택 인자 `snapshot`(슬롯 이름)을 받아 그 슬롯에 물음. 없으면 기본 슬롯(첫 `--data`)
- 답의 `snapshot.name`이 어느 슬롯이 답했는지를 말함
- 사이드카 옵션(`--report`, `--delta`, `--coverage`, `--metrics`)과 `--repo`는 기본 슬롯에만 적용됨. 다른 슬롯은 atlas 파일만으로 답함
- 다시 읽기와 그 오류는 슬롯마다 따로: 한 슬롯의 파일을 읽지 못해도 그 슬롯을 부른 호출만 `isError: true`이고, 다른 슬롯의 답은 영향이 없음
- `atlas_graph_diff`: `baseSnapshot`, `headSnapshot`(슬롯 이름)으로 올려 둔 두 데이터를 비교함

**`atlas_graph_diff`와 `semHash`**

- 답의 `hasSemHash`는 비교한 두 데이터에 `semHash`가 있는지(`true`/`false`). `true`이면 함수 구획에 `functions.semChanged`(`semHash`가 달라짐: 뜻이 바뀜), `functions.depChanged`(`depHash`가 달라짐: 부르거나 참조하는 것이 바뀜), `functions.cosmeticOnly`(`hash`는 달라졌는데 `semHash`와 `depHash`는 같음: 주석이나 서식만 바뀜)가 더해지고 `counts`에 그 수가 들어감
- `semHash`가 없는 데이터(Rust, 예전 C/C++)의 답은 전과 같음

**`atlas_coverage`**: C/C++ 빌드 보고서에 `peakRssBytes`, `workerPeakRssBytes`(19장)가 있으면 요약에 그대로 보임. C/C++ 빌드 보고서에 `refsOpUnknown`(매크로 안의 연산자라 읽기인지 쓰기인지 정하지 못한 참조 수)이 있으면 요약에 그대로 보임. 0이면 보고서에 없음.

## 17. 비호출 참조 색인 (refs)

호출 그래프에 나타나지 않는 참조: 함수가 쓰는 타입, 필드, 전역 변수, 열거자, 매크로. C/C++ 추출기가 저장소 안에 정의된 심볼만 넣음. `validate`는 형식과 `sym`이 `symbols` 범위 안인지를 봄.

```json
"refs": {
  "symbols": [
    {"symbol": "c:@g_flag", "name": "g_flag", "kind": "global", "file": "src/a.h", "line": 3},
    {"symbol": "macro:src/a.h:5:LIMIT", "name": "LIMIT", "kind": "macro", "file": "src/a.h", "line": 5}
  ],
  "byFn": {
    "a::run": [{"sym": 0, "access": 2, "lines": [12]}, {"sym": 1, "lines": [12, 14]}]
  }
}
```

| 필드 | 필수 | 내용 |
|---|---|---|
| `symbols` | 선택 | 심볼 목록(`RefSymbol`). `byFn`이 차례 번호로 가리킴 |
| `symbols[].symbol` | 필수 | 바뀌지 않는 키. Clang USR, 매크로는 `macro:<파일>:<줄>:<이름>` |
| `symbols[].name` | 필수 | 한정된 이름. 예: `Foo::bar`, `g_flag`, `LOG_ERR` |
| `symbols[].kind` | 필수 | `RefKind`: `type`, `field`, `global`, `enumerator`, `macro` |
| `symbols[].file`, `line` | 필수 | 정의 위치 |
| `byFn` | 선택 | `{함수 id: [RefUse]}`. 그 함수가 참조하는 심볼마다 하나 |
| `byFn[][].sym` | 필수 | `symbols`의 차례 번호(0부터) |
| `byFn[][].access` | 선택 | 값 심볼(`field`, `global`)의 접근 비트(0~7): `1` 읽기, `2` 쓰기, `4` 쓸 수도 있음(`may_write`: 주소나 non-const 참조를 다른 함수에 넘김). `3`은 읽고 씀. `0`(값이 아닌 심볼)이면 쓰지 않음. `atlas_smells`의 `global_state`는 `2`(확인된 쓰기)만 셈 |
| `byFn[][].lines` | 선택 | 함수 본문에서 참조가 있는 줄(1부터, 매크로 안이면 펼쳐진 자리의 줄). 정렬하고 겹친 것을 뺌 |

- 비어 있는 `symbols`와 `byFn`은 쓰지 않음. `refs`가 없는 데이터는 전과 똑같이 읽히고 검사됨
- 개인 작업 공간 delta(12장)는 색인이 달라지면 `refs` 전체를 실음
- MCP `atlas_refs`(16장)가 이 색인을 뒤집어(심볼에서 함수로) 답함

## 18. 본문 없는 데이터 (`build --no-code`)

소스 본문을 데이터에 담을 수 없는 저장소(접근 제한, IP 보호)를 위한 형식. `repo-atlas build <폴더> --no-code`는 평소대로 추출하고 언어 브리지까지 합친 뒤, 검사하고 쓰기 직전에 본문을 지움. 모든 언어(Rust, C/C++, Go, Python, TS/JS, Tcl)에서 같음.

| 필드 | 지운 뒤 |
|---|---|
| 최상위 `noCode` | `true` |
| `code` | `""`. `base.functions`와 커밋 delta의 `added`, `modified` 함수 모두 |
| `hash` | 그대로(지우기 전 본문의 해시). 커밋 사이의 "수정" 판정과 `diff`가 전과 같음 |
| `signature` | 본문의 `{` 앞까지를 한 줄로 이은 선언부. Python 파일(`.py`)과 `{`가 없는 본문은 첫 줄만. 추출기가 이미 넣었으면 그 값 |
| `metrics` | `{cyclomatic, maxNesting, params, loopDepth?}`: 지우기 전 본문에서 `atlas_hotspots`와 같은 방법으로 잰 값. 추출기가 이미 넣었으면 그 값 |
| `endLine` | 없던 함수는 `line` + 본문 줄 수 - 1. 줄 수 지표가 지우기 전과 같게 남음 |
| 엣지의 `cond`, `sites[].cond` | 그대로. 소스에 적힌 조건 글자가 남음 |

- `validate`: `noCode: true`이고 `code`가 `""`이면 `hash`의 형식만 봄(5장의 `fn_hash_mismatch`). 그 밖의 검사는 같음
- MCP: `atlas_symbol`의 `function.signature`와 이름이 겹칠 때의 후보 목록은 저장된 `signature`를, `atlas_hotspots`의 `metrics`는 저장된 `metrics`와 `endLine`을 씀. 본문을 읽지 않는 `atlas_search`, `atlas_trace`, `atlas_impact`, `atlas_tests_for`, `atlas_refs`는 전과 같음. `atlas_smells`의 `loop_hot_op`은 본문을 읽으므로 `counts.loop_hot_op`이 0이고 행이 없음. `redundant_call`도 같음
- `update`: 기준이 `noCode: true`면 작업 트리 쪽도 같은 방법으로 지운 뒤 비교함 (12장)
- `pack`, `tui`: 그대로 열리고 코드 칸만 비어 보임. 본문 없는 데이터용 화면은 따로 없음
- `signature`에는 선언부(매개변수 이름과 타입)가 남음. 파일 단위 의사 함수(Python `<module>`, Tcl `<init>` 등)는 첫 `{` 앞의 최상위 문장이 `signature`에 들어갈 수 있음. `summary`, `doc`, `keywords`, 파일 경로, 함수 이름도 그대로 남으므로 파일 권한은 소스와 같은 기준으로 둘 것

## 19. 빌드 보고서의 단계 시간과 메모리 (C/C++)

`build --report <파일>`이 쓰는 C/C++ 보고서(atlas-data가 아님)의 선택 필드. 없는 보고서는 전과 같이 읽힘.

| 필드 | 내용 |
|---|---|
| `timings` | `[{phase, wallMs, peakRssBytes?}]`. 빌드 단계마다 걸린 시간(밀리초)과, 잴 수 있으면 최대 상주 메모리(바이트). 비어 있으면 쓰지 않음 |
| `peakRssBytes` | build 프로세스의 최대 상주 메모리(바이트) |
| `workerPeakRssBytes` | 번역 단위를 파싱한 worker 프로세스들의 최대 상주 메모리 중 가장 큰 값(바이트) |
| `unitCoverage` | `[{unit, status, includes}]`. 컴파일 구성마다 한 행이라 같은 `unit`이 여러 번 나올 수 있음. `status`는 `ok`, `error`, `failed`. `includes`는 저장소, `--include-root`, 그 밖의 프로젝트 헤더이고, 저장소와 `--include-root` 밖의 시스템 헤더(`/usr/include` 등)와 컴파일러 헤더는 v0.6.0부터 뺌 |
| `libclangPath` | 실제로 로드된 `libclang` 라이브러리 경로 |
| `libclangAbi` | `libatlas_clang` 확장 ABI 판(번들 사이드카는 `3`, 호스트 `libclang` 2-pass IR 경로는 `0`) |
| `pch` | `PchStats` (v0.7.0). 그룹 수, 종류별(`prefix`/`cluster`/`chainedCluster`/`system`) 재사용·컴파일·실패·소요 시간·용량, `unitsWithPch`/`unitsWithoutPch`, 재시도·폴백 사유, 그룹별 `inefficient` 플래그 |

- 메모리 값은 Linux에서만 있음(`/proc/self/status`의 `VmHWM`). Windows와 macOS에서는 필드가 없음
- `repo-atlas mcp --report`의 `atlas_coverage`가 `peakRssBytes`, `workerPeakRssBytes`를 있을 때 그대로 보임 (16장)
- `build --shard K/N`은 atlas-data를 쓰지 않고 `--report`를 주면 이 보고서만 씀

**전체 오류 목록 (`build`, `update`의 `--diagnostics-out <파일>`, v0.6.0)**

보고서의 `errors`는 처음 20건의 요약이고, 이 파일은 모든 번역 단위의 오류를 한 줄에 하나씩 담은 JSONL. 번역 단위 차례이고 캐시 적중 여부와 상관없이 같음.

```json
{"unit":"src/a.cc","file":"src/a.h","line":3,"column":10,"severity":"fatal","category":"missing_header","message":"'gen.h' file not found"}
```

| 필드 | 내용 |
|---|---|
| `unit` | 번역 단위 |
| `file`, `line`, `column` | 오류 위치(`DiagRecord`). 저장소 밖이면 절대 경로, 위치가 없으면 `file`이 `""` |
| `severity` | `error`, `fatal`, 번역 단위를 아예 읽지 못했으면 `failed` |
| `category` | `missing_header`, `undeclared`, `other`. `severity`가 `failed`면 `parse_failed` |
| `message` | clang의 메시지. `failed`면 읽지 못한 까닭 |

**진행 기록 (`build --progress-jsonl <파일>`, v0.9.0)**

모든 언어의 빌드가 일어나는 대로 쓰는 JSONL. 첫 줄은 `"schema":"repo-atlas-progress/1"`과 `lang`이 있는 `build_start`. 모든 줄에 `event`, `ts`(Unix 초), `elapsedMs`가 있음.

| `event` | 필드 |
|---|---|
| `phase_start`, `phase_end` | `phase`, 끝에는 `wallMs`와 `peakRssBytes?` |
| `parse_progress` | C/C++만. `done`, `total`, `hits`(캐시), `parsed`, `etaMs?`, `rssBytes?`. `--shard-queue`에서는 선점한 묶음마다 다시 셈 |
| `pch_progress` | C/C++만. `group`, `outcome`, `done`, `total` |
| `commit_progress` | C/C++의 히스토리만. `index`, `total`, `sha` |
| `done` | 성공한 빌드의 마지막 줄. `peakRssBytes?` (`message`는 없음) |
| `error` | 실패한 빌드의 마지막 줄. `message`(실패한 까닭) |

## 20. 버전, 호환성 정책과 운영 절차 (F2)

형식 다섯에 판 이름이 있고, 올리는 기준이 서로 다름. 회귀 시험은 `crates/atlas-model/tests/stage3_compat.rs`.

| 형식 | 판 | 올리는 때 |
|---|---|---|
| atlas-data와 사이드카의 `schema` | `repo-atlas/1`, `repo-atlas-delta/1`, `repo-atlas-coverage/1`, `repo-atlas-metrics/1` | 이미 있는 필드의 뜻이나 형식을 바꾸거나 필수 필드를 더할 때만. 지금까지 없음 |
| 진행 기록(JSONL)의 `schema` | `repo-atlas-progress/1`(19장), `atlas-harness-progress/1`(`atlas-harness run --progress-jsonl`) | 이미 있는 이벤트나 필드의 뜻을 바꿀 때. 이벤트와 필드는 더할 수 있으므로 읽는 쪽은 모르는 것을 건너뜀 |
| 묶은 형식(`atlas_model::packed`)의 머리글 | `RATLAS` + 판 4 | 화면(뷰어 엔진)이 읽는 열을 더하거나 바꿀 때만 |
| C/C++ 파싱 캐시 | `repo-atlas-cpp-cache/<N>`(지금 28, `crates/atlas-cpp/src/cache.rs`의 `FORMAT`, `.r28` 바이너리 배치 `AC28`: 번역 단위의 모든 오류 진단(`DiagRecord`, 19장) + 상위 우선순위 헤더 섀도잉 감시 경로(`shadow_paths`) + `lz4_flex` + `postcard` 문자열 테이블 + 압축 `StoredIr` + `has_placeholders` 우회) | 캐시 항목의 배치나 열쇠의 뜻이 바뀔 때 |
| 실행 파일 | SemVer `vX.Y.Z`(workspace `Cargo.toml`의 `version`) | 아래 "릴리스" |

**`repo-atlas/1`: 더하기만 함 (additive-optional)**

- 새 정보는 선택 필드로만 더함. 그 필드가 없는 데이터는 전과 바이트 단위로 같게 읽히고, 검사되고, 패킹되어야 함. Stage 3이 더한 `refs`, `noCode`, `semHash`, `depHash`, `signature`, `metrics`, v0.3.0의 `semLines`, v0.3.8의 `repo.library`가 그 예이고, Stage 0~2의 fixture(`strata`, `synth-small`, `cpp-synth`)가 그대로 통과하는지를 시험이 봄
- 새 필드는 비어 있으면 쓰지 않음(`skip_serializing_if`). 그래야 그 필드를 안 쓰는 추출기의 출력이 달라지지 않음
- 사이드카도 같음: v0.9.0의 `repo-atlas-coverage/1`(`observedFiles`, `unmappedFiles`, `measuredZeroSymbols`, `tests[].mappedFiles`, `ambiguousRecords`, `ambiguousSample`)과 `repo-atlas-metrics/1`(`externalSelfPct`), v0.10.0의 `repo-atlas-metrics/1`(`externalCallees`)의 새 필드는 모두 선택이라 새 판은 옛 파일을 그대로 읽음. 새 필드가 든 파일은 `deny_unknown_fields` 때문에 그 필드를 모르는 구버전 리더(예: `externalCallees`가 있는 사이드카는 v0.9.x 이하)가 거부하므로 읽는 쪽을 먼저 올릴 것
- 모르는 필드는 받지 않음: 타입 있는 레코드는 모두 `deny_unknown_fields`이고 `validate`는 `field_unknown`으로 잡음(8장). 그래서 새 필드를 쓰는 데이터는 그 필드를 아는 판 이상의 repo-atlas로만 읽힘. 읽는 쪽(MCP 서버, CI의 `validate`)을 먼저 올리고 만드는 쪽(`build`)을 나중에 올릴 것
- 필드를 더할 때 함께 고치는 것: `schema.rs`의 레코드, `validate.rs`의 허용 필드와 형식 검사, 이 문서의 표, 그리고 화면이 쓰지 않으면 `packed.rs`에서 뺀다는 것(9장 목록)
- 뜻을 바꾸거나 필드를 없애야 하면 `repo-atlas/2`로 올림. `/1` 데이터는 다시 `build`해서 옮기고, 자동 변환은 두지 않음

**묶은 형식: 판 4를 유지하는 기준**

- 화면이 쓰지 않는 정보(리팩터링용 메타데이터: 9장 목록)는 패킹할 때 뺌. 그런 필드를 더하는 것은 묶은 형식을 바꾸지 않으므로 판을 올리지 않음. Stage 3의 필드는 모두 이 경우라 판 4 그대로
- 화면이 읽을 열을 더하거나 열의 뜻을 바꿀 때만 판을 올림. 그때 `MAGIC`의 판 바이트를 올리고, 9장의 판 설명과 `viewer/dist/`(같은 엔진)를 함께 고침
- pack HTML은 자기 엔진을 담고 있어 옛 페이지는 그대로 열림. `decode`는 바로 앞 판(3)까지 읽고, 그보다 오래된 묶음은 `atlas-data.json`에서 다시 패킹함

**파싱 캐시: `repo-atlas-cpp-cache/<N>`**

- `N`과 추출 버전 `EXTRACT_VERSION`(v0.8.0), libclang 버전과 ABI는 캐시 열쇠의 소금에 들어가므로, 올리면 옛 항목은 맞는 것이 없어 다시 파싱됨. 실행 파일의 내용 해시는 v0.8.0부터 들어가지 않음. 캐시 폴더를 지울 필요는 없고 결과 데이터도 캐시 유무와 상관없이 같음. 남은 옛 항목은 `cache prune`으로 지우며, 그 수는 빌드 보고서의 `cache.obsoleteEntries`(v0.8.0, 0이면 없음)
- 올리는 때: `N`은 항목의 배치나 직렬화가 바뀔 때와 열쇠에 넣는 것의 뜻이 바뀔 때, `EXTRACT_VERSION`은 같은 입력에서 추출기가 다른 결과를 내게 될 때(추출 규칙 수정), `shard_gather::FORMAT_VERSION`은 `SG01` 파일의 배치가 바뀔 때. 헷갈리면 올림: 안 올려서 생기는 것은 조용히 틀린 데이터이고, 올려서 드는 것은 한 번의 다시 파싱
- `build --shard K/N`으로 나눠 채우는 러너들은 `N`, `EXTRACT_VERSION`, libclang 버전과 ABI가 같아야 함(v0.8.0부터 실행 파일이 같을 필요는 없음). 다르면 서로의 항목을 못 씀. 분배는 `mod`(기본, `i % N == K`), `group`(PCH 그룹), `cost`(비용 프로파일 LPT), `block`(비용 프로파일 연속 구간)을 지원하며, `block`과 `--shard-gather-out`으로 `SG01` 부분 병합 파일을 만든 뒤 `--merge-shards`로 합칠 수 있음. 동적 작업 분배는 `--shard-queue <폴더>`(+ 오프라인 복구 `--reclaim-claims`)를 씀
- 영구 PCH 저장소는 `build --cache-dir` 경로의 하위 디렉터리가 아니라 형제 디렉터리 `<cache_dir>-pch`(`pch-cache/1`)에 둠(`--no-cache`·`--overlay`에서는 비활성). `--pch-warm`으로 공유 PCH를 먼저 채울 수 있음
- 대용량 조회 가속 캐시(`ABIN` v1, 매직 `ABIN\x01\x00`, v0.7.0): 검증 통과한 `atlas-data.json`의 무손실 4-섹션(`Header`, `Graph`, `Refs`, `Code`) LZ4 캐시. 사용자 캐시 폴더(`$XDG_CACHE_HOME/repo-atlas/atlas-bin` / `%LOCALAPPDATA%\repo-atlas\atlas-bin`)에 원본 전체 SHA-256·길이·도구 버전·섹션 해시와 함께 보관되며, 원본이 바뀌면 자동 무효화됨. `repo-atlas validate`는 캐시를 거치지 않고 원본을 직접 검사함

**릴리스**

- 태그는 SemVer `vX.Y.Z`이고 workspace `Cargo.toml`의 `version`과 같게 둠. 데이터의 `snapshot.toolVersion`이 이 값
- 올리는 자리: 선택 필드, 명령, 옵션, MCP 도구를 더하면 minor(1.0 전에는 `0.Y`가 minor 구실). 데이터나 답이 달라지지 않는 수정은 patch. `schema`를 `/2`로 올리거나 명령, 옵션, MCP 답의 필드를 없애면 major
- 릴리스 전에 `./scripts/check.sh`, `node scripts/third-party-notices.mjs --check`, 그리고 성능이 걸린 변경이면 `python3 -B scripts/eval_perf.py --exe target/release/repo-atlas --atlas <build로 만든 대형 atlas> --iters 30 --gate-io --gate-startup-io --gate-latency`가 통과하는지 보고 수치를 앞 릴리스와 견줌
- 릴리스 노트에 적는 것: 더한 필드와 그 필드를 읽는 데 필요한 가장 낮은 판, 파싱 캐시 판을 올렸는지(첫 빌드가 느려짐), 묶은 형식 판을 올렸는지

**소유자와 이슈 접수 (초안)**

- 소유자: 저장소 관리자(GitHub `Shinick-Han/repo-atlas`). 형식(이 문서)과 호환성 판단의 최종 결정을 함
- 접수: 그 저장소의 GitHub Issues. 데이터가 틀렸다는 보고에는 `repo-atlas --version`, 데이터의 `snapshot`, `validate --format json` 결과, 가능하면 `build --report` 파일을 붙임. 소스 본문을 붙일 수 없는 저장소는 `build --no-code` 데이터로
- 이 항목은 초안: 담당 팀과 응답 기한이 정해지면 여기에 적음

**`THIRD-PARTY-NOTICES.md` 갱신**

- 의존성을 더하거나, 판을 바꾸거나, 뺐으면(`Cargo.lock`, `desktop/Cargo.lock`, `viewer/package-lock.json`이 바뀜) `node scripts/third-party-notices.mjs`를 돌려 파일을 다시 만들고 lock 파일과 같은 커밋에 넣음. 손으로 고치지 않음
- 스크립트는 lock 파일이 고정한 판을 `cargo metadata`로 읽어 실행 파일에 들어가는 일반 의존성의 라이선스를 적음. `--check`는 파일이 지금 의존성과 다르면 실패
- 새 의존성의 라이선스가 지금 목록에 없는 종류이면(카피레프트 등) 넣기 전에 소유자에게 확인함
