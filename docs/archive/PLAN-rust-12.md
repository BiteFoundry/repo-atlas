# Rust 전환 12단계 계획: 라이브러리가 부르는 구현 분류, feature를 켠 색인

11단계 뒤 구조 지도를 실제 저장소에 쓸 때 걸리는 것 둘을 고친다. 의미 보강(RAG 색인, 임베딩, 리랭킹)은 이번 범위 밖.

- 데이터 형식: `repo-atlas/1`에 선택 항목만 더할 수 있음. 더한 항목이 없는 데이터는 지금과 똑같이 읽히고 검사됨
- 진행: 11단계처럼 하위 에이전트 둘이 각자 git worktree에서 나란히 진행하고 main에 차례로 옮긴다. 결과는 `docs/RESULT-rust-12.md`로 모은다

## 1. 지금 상태

| 항목 | 지금 |
|---|---|
| 어느 커맨드에서도 닿지 않는 함수 | uv 1,889개, qdrant 4,359개. 가장 큰 몫은 저장소 밖 trait의 구현(`Display::fmt`, `From::from`, serde의 `Visitor` 등). 라이브러리가 부르므로 저장소 코드에서 들어오는 엣지가 없고, 화면과 보고서에서 버려진 코드처럼 보임 |
| 기본이 아닌 cargo feature 아래 코드 | rust-analyzer가 기본 기능으로만 색인해 지도에 없음. uv의 `uv self update`(`self-update`), `uv-dev render-benchmarks`(`render`)는 핸들러를 몰라 인라인으로 둠. qdrant의 staging, service_debug 아래 코드도 빠짐 |

## 2. 두 묶음

| 묶음 | 내용 | 고치는 곳 | 끝난 기준 |
|---|---|---|---|
| 12-1 라이브러리가 부르는 구현 | 저장소 밖 trait의 구현 메서드에 선택 항목(어느 trait인지)을 달고, 엔진과 화면, 보고서에서 "닿지 않는 함수"와 따로 셈. 엣지는 새로 잇지 않음. 화면: 함수 상세에 "라이브러리가 부르는 구현(trait 이름)", 닿지 않는 함수 목록과 수치에서 분리, 지도에서 구별되는 표시 | `crates/atlas-extract`(표시 달기), `crates/atlas-model`(스키마와 검사), `crates/atlas-engine`(수치), `crates/atlas-wasm`, `viewer/src`, `crates/atlas-tui`, `docs/DATA-SCHEMA.md`, `docs/BUILD-GUIDE.md` | uv와 qdrant에서 닿지 않는 함수를 "라이브러리가 부르는 구현"과 "그 밖"으로 나눈 표(trait별 상위 몇 개). 표시가 맞는지 무작위 30개를 코드와 맞춰 봄. 표시가 없는 데이터의 정답 파일과 화면 비교 항목, 터미널 화면 파일은 그대로. 바뀐 것은 하나씩 이유를 씀 |
| 12-2 feature를 켠 색인 | `repo-atlas build`에 색인할 cargo feature를 고르는 옵션(`--features`, `--all-features`, 필요하면 `--no-default-features`)과 `atlas.toml` 설정. rust-analyzer 설정과 색인 전 `cargo check`에 같은 feature를 넘김. 데이터 메타에 어떤 feature로 색인했는지 남김. 히스토리와 `--append`도 같은 설정 | `crates/atlas-cli`, `crates/atlas-extract`(필요한 곳만, 12-1과 겹치지 않게), `docs/BUILD-GUIDE.md`, `docs/DATA-SCHEMA.md`(메타 항목을 더하면), `watch/large/uv-expected.json`, `scripts/scale-real.mjs` | uv에서 `--features self-update`(또는 필요한 feature)로 색인하면 `uv self update`의 핸들러를 찾음. 정답 목록을 그 경우에 맞게 둘로 나누거나 표시하고, 기본 기능 결과는 그대로. qdrant에서 feature를 켠 색인의 함수, 엣지, 커맨드 수 차이를 씀. 옵션 없이 돌린 결과는 바이트 단위로 지금과 같음 |

## 3. 규칙

- 11단계와 같음: 2026-11-11 이전 판만, 일반 User-Agent, 남의 저장소 코드는 커밋하지 않음, 잰 것만 씀, stop-slop-ko 검사 WARN 0, `scripts/check.sh` PASS, 커널과 시스템 설정은 바꾸지 않음
