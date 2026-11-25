# Rust 전환 5단계 결과: 실제 저장소에서 데이터 만들기

계획은 `docs/PLAN-rust-5.md`. 세 묶음으로 나눠 커밋한다.

## 5-1 추출 핵심

`crates/atlas-extract`와 `repo-atlas build <폴더>`. rust-analyzer로 색인하고, 함수, 호출 엣지, trait 구현 엣지, 테스트, 공통 유틸, 실행 파일 커맨드를 만든 뒤 바로 검사한다.

### 만드는 방법

| 항목 | 방법 |
|---|---|
| 색인 | `rust-analyzer scip .`을 대상 폴더에서 실행. `--scip`으로 이미 만든 색인을 줄 수 있음 |
| 패키지와 실행 파일 | `cargo metadata --no-deps --offline`. 경로는 workspace 기준 상대 경로로 바꿈 |
| 함수 | 정의가 workspace 패키지에 있고 본문이 있는 함수와 메서드. 테스트 코드(`#[cfg(test)]` 모듈, `tests/`), `examples/`, `benches/`, `build.rs`는 그래프에서 뺌 |
| 본문, 줄 | SCIP의 `enclosing_range`로 자르고 앞의 문서 주석을 뺌. 속성(`#[inline]` 등)은 남김. 공통 들여쓰기를 지움 |
| 요약 | 문서 주석의 첫 문장 |
| 호출 엣지 | 함수 본문 안에 있는 다른 함수 참조. 가장 안쪽 함수를 호출하는 쪽으로 봄. 값으로 넘긴 함수(`filter_map(parse_line)`)도 호출로 셈 |
| trait 엣지 | `Trait#method` 참조(`dyn`, 제네릭)를 같은 trait 이름과 메서드 이름의 구현 메서드 전부로 잇고 `conf: "inferred"`. 표준 라이브러리 trait은 대상 아님 |
| 테스트 | `#[test]`, `#[tokio::test]` 등. 진입 함수는 테스트가 부르는 그래프 함수이고, 테스트 전용 도우미 함수를 거친 호출도 따라감 |
| 공통 유틸 | 그래프 함수에서 오는 호출 지점 수가 상위 2%이면서 5 이상 |
| 커맨드 | 실행 파일마다 `main` 하나(`bin:<이름>`, 묶음 "실행 파일"). 프레임워크 어댑터는 5-2 |
| 커밋 | `git log -1`의 짧은 sha, 제목, 날짜. 제목 끝의 `(#123)`을 PR 번호로 |

### 확인

- 고정 사례 `fixtures/extract-mini`: shop-core(trait `Store`와 구현 2개, 공통 로그 함수, 단위 테스트 2개, 통합 테스트 1개), shop-api(axum, tokio 채널과 spawn), shop-cli(clap derive, reqwest). 색인을 커밋해서 `cargo test`는 rust-analyzer 없이 돈다
  - 함수 27, 호출 엣지 27, trait 엣지 6, 테스트 3, 커맨드 2, 공통 유틸 1(`log::event`, 호출 지점 6). 손으로 확인한 값을 `tests/mini.rs`에 적음
  - 색인은 다시 만들어도 sha256이 같음. 프로젝트 경로를 `file:///extract-mini`로 바꾸고 홈 경로가 남으면 실패하게 함
  - 엔진 정답 파일도 만들어서, Rust 엔진과 뷰어의 wasm 엔진이 추출 데이터로도 같은 결과를 내는지 `check.sh`가 봄
- mdBook `bd27e12`(Rust 18,173줄): 파일 85, 함수 352, 호출 엣지 504, trait 엣지 54, 커맨드 5, 테스트 310. `validate` 오류 0, 경고 125(요약 없음 122, 진입 함수 없는 테스트 2, 닿지 않는 함수 1건)
  - 호출 엣지 정확도: 무작위 50개를 소스와 대조해 50개 모두 실제 호출. 엣지 558개 전부에서 대상 함수 이름이 호출하는 쪽 본문에 나옴
  - 커맨드에서 닿지 않는 함수 54개: 라이브러리 공개 API(`MDBook::with_renderer` 등), 표준 trait을 거치는 호출(`for` 루프의 `Iterator::next`, `format!`의 `Display::fmt`, `From::from`), 그 아래 함수들
  - 화면: 패킹한 HTML(1,158KB, 데이터 원본 517KB, gzip 91KB)을 headless Chromium으로 열어 커맨드 5개를 차례로 고르고, mdbook 커맨드 그래프의 노드 271개를 모두 누르고, 호출 트리와 전체 저장소 그래프를 열었음. 콘솔 에러 0, 외부 요청 0
- 이 저장소: 파일 35, 함수 202, 호출 엣지 327, 커맨드 1, 테스트 46. 오류 0. 닿지 않는 함수 67개는 대부분 `atlas-wasm`의 `wasm_bindgen` 내보내기와 그 아래(5-2의 FFI 어댑터 몫)

### 시간과 메모리

| 대상 | 단계 | 시간 | 최대 메모리 |
|---|---|---|---|
| mdBook | 색인 + 추출 + 검사 | 15.2초 | 1.9GB (rust-analyzer) |
| mdBook | 추출 + 검사 (`--scip`) | 0.08초 | 24MB |
| 이 저장소 | 색인 + 추출 + 검사 | 9.3초 | 1.0GB |

- 같은 저장소를 색인부터 다시 돌린 결과와 미리 만든 색인으로 만든 결과가 바이트 단위로 같음
- 대상 저장소는 자기 툴체인으로 색인된다. 그 툴체인에 rust-analyzer가 없으면 `--rust-analyzer "rustup run 1.99.1 rust-analyzer"`

### 이름 규칙

- `id`: 심볼 경로. `mdbook_driver::mdbook::MDBook::build`, trait 구현은 `shop_core::<MemStore as Store>::get`. 실행 파일마다 있는 `main`처럼 같은 경로를 여러 파일이 정의하면 `@파일`을 붙임
- `name`: `MDBook::build`, `validate`. 같은 이름이 여럿이면 앞에 모듈(`build::execute`, `serve::execute`), trait 구현이면 뒤에 trait(`LineRange::from (From<RangeFull>)`)

### 5-1에서 남긴 것

- 표준 trait을 거치는 호출(`Iterator::next`, `Display::fmt`)은 잇지 않음. 잇는 기준을 정하지 못했음

## 5-2 진입점과 경계

`crates/atlas-extract/src/syntax.rs`(syn 2.0.119로 호출 위치, 인자 범위, 조건식, match 분기, Subcommand enum, 내보낸 함수, 문자열을 읽음)와 `adapters.rs`. 어떤 프레임워크 호출인지는 호출 이름 위치의 SCIP 심볼로 판단한다. syn이 주는 위치는 글자 단위 열이라 SCIP처럼 UTF-8 바이트 열로 바꾼다.

| 어댑터 | 찾는 것 | 결과 |
|---|---|---|
| axum | `route`, `nest`, `merge`, `layer`, `route_layer`. 중첩 라우터를 만드는 함수를 따라가 접두어와 미들웨어를 합침 | HTTP 커맨드(`GET /v1/items`), 핸들러 → 미들웨어 `mw` 엣지. 등록 코드의 참조는 호출로 세지 않음 |
| clap 빌더 | `match ….subcommand() { Some(("build", m)) => … }`. 설명은 `Command::new("build").about(…)` | CLI 커맨드(`mdbook build`) |
| clap derive | `#[derive(Subcommand)]` enum의 variant로 나뉘는 `match`. 이름은 kebab-case나 `#[command(name)]`, 설명은 variant 문서 주석 | CLI 커맨드(`shop add`) |
| FFI | `#[wasm_bindgen]` 함수와 impl 블록의 pub 메서드(`js_name`, `constructor`), `#[no_mangle]` | FFI 커맨드(`JsSession.reachAll`) |
| spawn | `tokio::spawn`, `spawn_blocking`, `std::thread::spawn` 등의 인자 안 호출. `process::Command::spawn`은 제외 | `spawn` 엣지 |
| 채널 | tokio, std, crossbeam, flume 등의 `send(T…)`와 T 채널을 `recv`하는 함수 | `chan` 엣지, `via: "T 채널 ⇢"`, inferred |
| HTTP 클라이언트 | reqwest(ureq, surf, isahc)의 get, post 등과 같은 함수 안의 URL 문자열 | 라우트 핸들러로 `net` 엣지, `via: "POST /v1/items ⇢"`, inferred |
| 조건 | 호출을 감싼 가장 안쪽 `if` 가지나 `match` 분기 | `cond: "[item.cents > 1_000_000]"`, else 가지는 `[… 아님]`, match는 `[대상 = 패턴]`. 같은 함수 쌍의 호출 지점 중 하나라도 조건이 없으면 비움 |

- 실행 파일 커맨드는 서브커맨드가 있어도 남김. 로거 초기화나 인자 정의처럼 시작할 때 도는 코드가 지도에서 빠지지 않게 하려는 것
- 분기 본문에 코드를 직접 쓴 경우(문장 여러 개인 블록, 그 자리에서 부르는 클로저)는 핸들러 함수가 없어 커맨드를 만들지 않고 보고서 `adapters.inlineHandlers`에 남김
- `pub async fn`인데 부르는 곳도 없고 커맨드 시작점도 아닌 함수는 보고서 `handlerCandidates`에 남김

### 확인

- 고정 사례: HTTP 커맨드 4, CLI 커맨드 3, 실행 파일 커맨드 2. `mw` 3(`/v1` 아래 핸들러 3개 → `require_key`, `/health`는 제외), `spawn` 1, `chan` 1(`AuditEvent 채널`), `net` 3(CLI의 요청 3개 → 라우트 핸들러), 조건이 붙은 호출 5. `router → health` 같은 등록 참조는 엣지에서 빠짐. 손으로 확인한 값을 `tests/mini.rs`에 적음
- mdBook: CLI 서브커맨드 7개 중 6개를 커맨드로 만들고, 클로저로 처리하는 `completions`는 인라인으로 보고. `serve`의 웹소켓 라우트도 핸들러가 클로저라 인라인으로 보고. `serve::execute → serve` spawn 엣지, `serve::execute → websocket_connection` 채널 엣지(`tx.send(Message::text("reload"))`와 `rx.recv()`). 조건이 붙은 엣지 191개
  - 조건 라벨 191개 모두 호출하는 쪽 본문에 그 조건식이 그대로 있음. 무작위 15개는 호출이 실제로 그 분기 안에 있었음
  - 검사 오류 0, 경고 125
- 이 저장소: FFI 커맨드 11(`atlas-wasm`의 `JsSession` 메서드와 `tokens`). CLI 서브커맨드 4개는 분기 안에 코드를 직접 써서 인라인으로 보고. 닿지 않는 함수가 67개에서 44개로 줄었음
- 화면: 고정 사례와 mdBook을 패킹해 커맨드를 고르고 노드를 모두 누름. `POST /v1/items`의 촌수에서 `shop add`가 "2촌, 간접 · POST /v1/items"로 나옴. 콘솔 에러 0, 외부 요청 0

### 남은 것

- actix-web, tonic, 내부 트리거(주기 작업) 어댑터
- 표준 trait을 거치는 호출

## 5-3 히스토리와 설정

- `build --last N` / `--commits A..B`(`crates/atlas-cli/src/build.rs`): 임시 git worktree를 하나 만들어 커밋마다 checkout, 색인, 추출. 끝나면(실패해도) worktree를 지움
- `atlas-extract/src/history.rs`: 스냅샷 둘의 변경분. 함수는 id로 맞춰 추가, 수정(레코드가 다름), 삭제. 엣지는 (from, to)로 맞추고, 삭제된 함수에 걸린 엣지는 함수 삭제가 함께 지우므로 `edges.removed`에 넣지 않음. 커맨드는 id로 맞추고 바뀐 커맨드는 삭제 후 추가
- 테스트의 `since`는 기준 커밋 뒤에 처음 나온 커밋. crate 목록은 어느 스냅샷에서든 쓰인 crate를 모두 모음
- `atlas-extract/src/config.rs`: `atlas.toml`. 고정 사례에 데이터 결합 1개, 내부 트리거 커맨드 1개(`shop_api::audit_loop`), 화면 시작 커맨드와 예시 질문을 넣음. 시작 함수가 없는 커맨드는 빼고 보고서 `configMissingRoots`에 남김
- toml 1.2.1. 같이 들어오는 toml_parser의 최신판 1.1.7은 오늘(2026-11-25) 나온 것이라 2주 지난 1.1.5로 고정

### 확인

- `tests/history.rs`: 고정 사례 데이터에서 함수 삭제, 본문 수정, 함수와 엣지 추가, 조건 변경, 커맨드 교체, 테스트 추가, 줄 번호만 바뀐 함수를 만들어 스냅샷 3개를 묶음. 검사를 통과하고, 엔진(`atlas_model::History`)으로 다시 적용하면 스냅샷 3개가 모두 그대로 나옴
- mdBook 최근 머지 10개(`5bfccddd` 기준, `bd27e123`까지): 스냅샷 11개
  - 마지막 스냅샷을 다시 적용한 결과가 5-2에서 bd27e123 하나만 추출한 데이터와 함수, 엣지, 커맨드, 테스트 모두 같음
  - 변경분이 있는 커밋은 둘. #3266은 함수 추가 1, 레코드 변경 36, 엣지 추가 3, 테스트 `rendering::unclosed_html_tags_line_numbers` 추가. #3269는 레코드 변경 26(해시가 바뀐 것은 6), 엣지 삭제 1, 테스트 `config::bad_config_in_html_table` 추가. 나머지 8개는 의존성, CI, 문서 변경이라 함수 변경 없음
  - `diff`(#3269 한 커밋): 선택 실행, 영향 커맨드 5, 다시 돌릴 테스트 103 / 310. 10개 전체: 전체 실행 필요(의존성 파일 변경, 공통 유틸 변경)
  - 화면: 영향 범위 탭이 기본으로 열리고, 타임라인 11칸에 커밋별 판정이 나옴. 기준을 첫 커밋으로 바꾸면 10개 묶음 판정으로 바뀜. 콘솔 에러 0, 외부 요청 0
- 시간: 스냅샷 11개 색인 217.3초(커밋당 15~31초), 추출 합계 1.7초, 전체 219.8초, 최대 메모리 1.9GB. 데이터 612 KB(스냅샷 하나는 527 KB), 패킹한 HTML 1,187 KB

### 남은 것

- CI용 이어 붙이기: 지금은 범위 전체를 매번 다시 색인함. 머지 하나만 색인해 기존 데이터에 커밋 하나를 더하는 명령이 필요함
- 줄 번호만 바뀐 함수도 레코드 전체가 변경분에 들어가 데이터가 커짐. 위치만 담는 가벼운 변경 형식은 스키마 변경이라 미룸
- actix-web, tonic 어댑터, 표준 trait을 거치는 호출
