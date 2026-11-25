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

### 남은 것

- 프레임워크 진입점(clap 서브커맨드, axum 라우트, wasm_bindgen), spawn, 채널, 네트워크 엣지, 조건식: 5-2
- 라우트 등록 코드(`Router::route(..., get(health))`)는 지금 `router → health` 호출 엣지로 잡힘. 5-2에서 커맨드로 바꾸고 이 엣지는 뺌
- 표준 trait을 거치는 호출(`Iterator::next`, `Display::fmt`)은 잇지 않음. 잇는 기준을 정하지 못했음
- 커밋 히스토리와 `atlas.toml`: 5-3
