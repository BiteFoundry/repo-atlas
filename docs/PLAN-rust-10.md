# Rust 전환 10단계 계획: 클릭 반응, 진입점과 엣지 정확도, 큰 실제 저장소, 상태 차트

9단계 뒤 처음 설계(`docs/BUILD-GUIDE.md`)와 견주어 남은 것 중, 사람이 준비할 재료(질문 세트, LLM 접근, 실제 statechart 산출물) 없이 할 수 있는 것을 네 묶음으로 나눈다.

- 범위 밖: LLM 의미 보강, 질문 세트로 재는 검색 품질, BM25와 임베딩, 설치 파일과 서명 배포, macOS와 Windows 빌드
- 데이터 형식: `repo-atlas/1`에 선택 항목 `statechart` 하나만 더함(10-4). 이 항목이 없는 데이터는 지금과 똑같이 읽히고 검사됨. 다른 항목과 엔진 계산 규칙은 그대로
- 진행: 9단계처럼 하위 에이전트가 묶음마다 git worktree에서 나란히 진행하고, 끝나면 main에 차례로 옮긴다. 결과는 `docs/result-10/10-N.md`에 쓴 뒤 `docs/RESULT-rust-10.md`로 모은다

## 1. 지금 상태

| 항목 | 지금 | 설계 기준(6장) |
|---|---|---|
| 56k 지도에서 노드 클릭 반응(headless Chromium) | 80~162ms(5번, 부하 0.7) | 100ms 이내 |
| 진입점 누락 | 재지 않음. 감시 중 놓친 것 둘(tokio-console의 clap derive `match`, rustypaste 라우트 11개에 HTTP 커맨드 7개) | 라우터 정의와 CLI help 대비 누락 0 |
| 호출 엣지 정확도 | 재지 않음 | 무작위 50개 확인, 95% 이상 |
| 미해결 호출 비율 | 보고서에 없음(inferred 엣지 수만 있음) | 보고서에 명시 |
| 가장 큰 실제 저장소 | tokio-console, 함수 590개. 5.6만 함수는 합성 데이터로만 잼 | 1.2M줄, 함수 약 5.6만 |
| 상태 차트 | 없음 | 설계 4장 |

## 2. 네 묶음

| 묶음 | 내용 | 고치는 곳 | 끝난 기준 |
|---|---|---|---|
| 10-1 클릭 반응 | 56k 그래프 지도에서 노드를 누른 뒤 다음 화면이 그려질 때까지를 줄임(흐리기와 강조의 스타일 계산, 상세 패널 그리기) | `viewer/src`, `viewer/template.html`, `viewer/dist` | 56k에서 첫 클릭을 포함한 클릭 반응이 headless Chromium에서 100ms 이내(지도 커맨드 범위와 전체 저장소, 각 10번 이상). 첫 화면 1.5초 기준 유지. 고정 사례 넷의 화면 비교 항목과 정답 파일 그대로 |
| 10-2 진입점과 엣지 정확도 | 감시 대상 넷의 진입점을 라우터 정의와 CLI help에서 손으로 뽑아 정답 목록으로 두고 비교. 놓친 것을 고침. 보고서에 미해결 호출 수. 무작위 엣지 50개 이상을 코드와 맞춰 봄 | `crates/atlas-extract`, `watch/`(정답 목록), `scripts/watch.mjs`, `docs/BUILD-GUIDE.md` | 감시 대상 넷의 진입점 누락 0(정답 목록 대비). 엣지 정확도 95% 이상(어떻게 골라 어떻게 확인했는지 씀). 기존 고정 사례와 mdBook의 정답 파일은 그대로이거나 바뀐 이유를 씀. 감시 기준 수치를 다시 만들고 바뀐 수치마다 이유 |
| 10-3 큰 실제 저장소 | 공개 Rust 저장소 하나 이상(20만 줄 이상, 2026-11-11 이전 커밋)에서 `build`, `validate`, `pack`, 웹 화면, 터미널, 데스크톱을 돌려 시간, 메모리, 크기를 잼. 막히는 곳을 고침 | 측정 스크립트(`scripts/`), 고쳐야 할 때 `crates/atlas-pack`, `atlas-model`, `atlas-engine`, `atlas-cli`의 속도와 메모리 부분. `atlas-extract`는 10-2와 겹치므로 꼭 필요한 곳만 | 큰 저장소 하나 이상에서 모든 단계가 끝까지 돌고, 단계별 시간과 최대 메모리, 데이터와 HTML 크기, 첫 화면과 클릭 시간을 표로 씀. 한 단계라도 10분을 넘거나 메모리가 16GB를 넘으면 원인을 찾아 줄이거나 이유를 씀 |
| 10-4 상태 차트 | statechart 산출물(`graph.dot`, `SPEC.tla`)과 `trace.json`(action에서 구현 함수로)을 `repo-atlas build --statechart <폴더>`로 읽어 데이터의 선택 항목 `statechart`에 넣음. 화면에 상태 차트 탭, 전이를 누르면 구현 함수 강조, 함수 상세에 "이 함수가 구현하는 전이", 매핑 안 된 action과 경로 밖 action 보고 | `docs/DATA-SCHEMA.md`, `crates/atlas-model`(스키마와 검사), `crates/atlas-extract`의 새 모듈 하나, `crates/atlas-cli`, `viewer/src`, 새 고정 사례 | 손으로 쓴 statechart 산출물과 trace로 만든 고정 사례에서 상태, 전이, 매핑, 보고가 정답과 같음. `statechart`가 없는 데이터의 정답 파일과 화면 비교 항목은 그대로 |

## 3. 규칙 (네 묶음 공통)

- 새 crate와 npm 패키지는 2026-11-11 이전 판만. 모든 잠금 파일이 이 조건을 지킴. crates.io와 npm 조회에는 일반 User-Agent(`repo-atlas-build (generic client)`)
- 남의 저장소 코드는 이 저장소에 커밋하지 않음
- 정답 파일이 바뀌면 바뀐 곳을 열어 보고 이유를 결과 문서에 씀
- 측정값은 잰 것만 씀. 다른 에이전트와 같은 VM을 쓰므로 잴 때의 부하도 적음
- 한국어 문서는 stop-slop-ko 검사(`slop_scan.py --info`) WARN 0
- `scripts/check.sh` PASS. `desktop/`을 고치면 `scripts/check-desktop.sh`도 PASS
