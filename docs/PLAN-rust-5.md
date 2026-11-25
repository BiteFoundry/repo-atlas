# Rust 전환 5단계 계획: 실제 저장소에서 데이터 만들기

목표: `crates/atlas-extract`와 `repo-atlas build`로 Rust 저장소에서 `atlas-data.json`(repo-atlas/1)을 만든다. 지금까지는 손으로 쓴 예시(strata)와 합성 데이터만 있었다. 끝나면 실제 저장소를 `build`, `validate`, `diff`, `pack`까지 한 번에 돌릴 수 있다.

- 범위: BUILD-GUIDE 2장의 1~3단계(추출, 진입점 탐지, 경계 연결)와 커밋 히스토리
- 범위 밖: LLM 의미 보강(한국어 요약, 예상 질문, 조건 라벨 다듬기), 검색 인덱스, 그래프 좌표, statechart. 요약은 문서 주석의 첫 문장을 그대로 씀
- 원칙: 같은 소스와 같은 인덱스면 같은 데이터. 결과는 항상 `validate`를 통과해야 하고, 확정하지 못한 엣지는 `conf: "inferred"`로 표시

## 1. 세 묶음

| 묶음 | 내용 | 끝난 기준 |
|---|---|---|
| 5-1 추출 핵심 | SCIP 읽기, 함수(본문, 해시, 요약, crate), 호출 엣지, trait 구현 엣지, 테스트 목록, 공통 유틸 표시. `repo-atlas build`가 스냅샷 하나를 씀 | 고정 사례의 정답 데이터와 같음. mdBook과 이 저장소에서 `validate` 오류 0. 호출 엣지 50개 표본 확인 |
| 5-2 진입점과 경계 | clap(빌더, derive), axum(route, nest, merge, layer), 실행 파일 `main`. spawn, 채널, 네트워크 엣지. 조건식 원문. 핸들러 후보 보고 | mdBook의 CLI 서브커맨드와 serve 라우트를 빠짐없이 찾음. 결과 화면이 콘솔 에러 없이 열림 |
| 5-3 히스토리 | 커밋 범위를 받아 커밋마다 다시 색인하고 변경분(delta), 바뀐 파일, 테스트 추가 시점을 씀. 설정 파일 `atlas.toml` | mdBook 최근 머지 10개로 만든 데이터에서 `diff`와 화면의 영향 범위가 나옴 |

## 2. 결정

| 항목 | 결정 | 이유 |
|---|---|---|
| 색인 | `rust-analyzer scip` (툴체인 1.99.1의 rust-analyzer 컴포넌트) | 타입 추론과 매크로 전개를 거친 정의와 참조. 같은 소스면 같은 바이트가 나옴(확인함) |
| SCIP 읽기 | `scip` 0.10.0 (2026-09-03), 의존하는 protobuf 3.7.2 | 공식 Rust 바인딩 |
| 함수 범위 | SCIP 정의의 `enclosing_range` | rust-analyzer가 모든 정의에 넣어 줌(이 저장소 2,183개, mdBook 4,342개 모두). 따로 파싱하지 않아도 됨 |
| 구문 분석 | `syn` 2.0.119 (full, visit), `proc-macro2`의 위치 정보 | 진입점 등록, spawn, 조건식을 찾는 데만 씀. 순수 Rust라 C 빌드가 없음. BUILD-GUIDE는 tree-sitter를 적었지만, 대상 저장소는 빌드되는 상태가 전제라 오류 허용 파서가 필요 없음 |
| trait 구현 | 구현 메서드 심볼(`impl#[타입][Trait]메서드().`)과 trait 메서드 심볼(`Trait#메서드().`)을 이름으로 맞춤. `dyn` 엣지, `conf: "inferred"` | rust-analyzer SCIP에는 구현 관계(relationships)가 비어 있음(두 저장소 모두 0개) |
| 함수 `id` | 심볼의 경로를 `::`로 이은 것(예: `mdbook_driver::builtin_renderers::CmdRenderer::render`). 겹치면 trait 이름을 붙임 | 커밋이 바뀌어도 같은 함수는 같은 id. 사람이 읽을 수 있음 |
| 요약 | 문서 주석의 첫 문장. 없으면 비움(`fn_summary_missing` 경고) | LLM 보강 전의 기본값 |
| 테스트 | `#[test]`, `#[tokio::test]` 함수. `entry`는 그 함수가 직접 부르는 저장소 안 함수. 종류는 `src/`면 단위, `tests/`면 통합 | 데이터 형식 7장 그대로 |
| 공통 유틸 | 호출 지점 수 상위 함수에 `hub`. 기준값은 보고서에 남김 | BUILD-GUIDE 2.3 |
| 히스토리 | 커밋마다 `git worktree`로 꺼내 다시 색인하고 스냅샷끼리 비교해 delta를 만듦 | 소스 텍스트 diff가 아니라 그래프 비교가 데이터 형식의 전제 |
| 설정 | 선택 파일 `atlas.toml`: 데이터 결합, 전체 실행 경로, 화면 문구, 추가 진입점, 제외 경로 | 자동으로 알 수 없는 것만 사람이 적음 |
| 보고서 | `build`가 수치 보고서를 함께 씀: 함수, 엣지 종류별 수, 해결 못 한 참조, inferred 비율, 진입점, 핸들러 후보 | BUILD-GUIDE 6장 품질 기준 |

## 3. 검증 대상

| 대상 | 쓰임 |
|---|---|
| `fixtures/extract-mini/` | 손으로 쓴 작은 workspace(axum, clap, tokio). 색인 파일과 정답 데이터를 함께 커밋해서 `cargo test`가 rust-analyzer 없이 돈다. 색인은 example이 다시 만들고 절대 경로를 지움 |
| mdBook `bd27e12` (2026-11-24, Rust 18,173줄, crate 9개) | 실제 저장소. clap 빌더 서브커맨드, axum(serve), `dyn Renderer`, 테스트. 라이선스(MPL-2.0) 때문에 결과 데이터는 커밋하지 않고 스크립트로 다시 만듦 |
| 이 저장소 | clap derive 서브커맨드(validate, diff, pack, build) |

## 4. 확인

- 고정 사례: 정답 데이터와 바이트 단위로 같음. 엣지 종류마다 사례가 하나 이상 있음
- 결과 데이터는 `validate` 오류 0. 경고는 보고서에 수로 남김
- 호출 엣지 정확도: mdBook에서 무작위 50개를 소스와 대조. 목표 95% 이상(BUILD-GUIDE 6장)
- 진입점: mdBook CLI 도움말의 서브커맨드 목록 대비 누락 0
- 화면: 패킹한 결과를 headless Chromium으로 열어 콘솔 에러 0, 외부 요청 0
- 시간과 메모리: 색인과 추출을 따로 잼
