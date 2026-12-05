# Rust 전환 9단계 계획: 첫 화면 속도, 실제 저장소 감시, 추출 보강, 앱 다듬기

8단계까지의 "남은 것"과 처음 설계에서 아직 하지 않은 것("공개 Rust 저장소 몇 개를 CI에서 정기적으로 돌려, 진입점 수와 엣지 수가 갑자기 바뀌면 알려 주게")을 네 묶음으로 나눈다.

- 범위 밖: 데이터 형식 `repo-atlas/1`(그대로 둠), 엔진 계산 규칙(정답 파일 그대로), 실시간 갱신, LLM 보강, 설치 파일과 서명 배포, macOS와 Windows 빌드
- 진행: 8단계처럼 하위 에이전트가 묶음마다 git worktree에서 나란히 진행하고, 끝나면 main에 차례로 옮긴다. 결과는 `docs/result-9/9-N.md`에 쓴 뒤 `docs/RESULT-rust-9.md`로 모은다

## 1. 지금 상태 (56k 합성 데이터)

| 항목 | 지금 | 출처 |
|---|---|---|
| 웹 화면, 커맨드 목록이 보일 때까지(headless Chromium) | 2.18~2.35초 | RESULT-rust-6 6-3 |
| 데스크톱, pack HTML을 열고 커맨드 목록까지(WebKitGTK, Xvfb) | 3.75~3.90초. 그중 웹뷰 안 뷰어 시작 2.8~3.0초 | RESULT-rust-8 |
| 데스크톱, JSON 처음 열기 | 5.57~5.62초. 패킹 1.3초가 가장 김 | RESULT-rust-8 |
| 실제 저장소 감시 | 없음. 5단계에서 mdBook과 이 저장소로 한 번씩 잼 | RESULT-rust-5 |
| 어댑터 | axum, clap, wasm_bindgen, tonic(단항 RPC), actix-web. 주기 작업과 tonic 스트리밍 RPC 없음 | RESULT-rust-8 8-3 |
| 터미널, 구간을 연달아 바꿈 | 진행 중인 계산을 멈추지 못해 세 번 누르면 1.35초 | RESULT-rust-8 |

## 2. 네 묶음

| 묶음 | 내용 | 고치는 곳 | 끝난 기준 |
|---|---|---|---|
| 9-1 첫 화면 속도 | 웹 화면이 시작할 때 하는 일(데이터 풀기, 엔진 만들기, 첫 비교, 패널 그리기)을 재고 줄임. 데스크톱 JSON 처음 열기의 패킹도 줄임 | `viewer/src`, `crates/atlas-wasm`, `crates/atlas-pack`, 필요하면 `atlas-engine`에 더하기만 | 56k pack HTML: headless Chromium에서 커맨드 목록까지 1.5초 이내, 데스크톱(pack HTML)에서 프로세스 시작부터 3.0초 이내. 고정 사례 셋의 화면 비교 항목(635개)과 정답 파일 그대로. `repo-atlas pack` 결과가 바뀌면 이유를 씀 |
| 9-2 실제 저장소 감시 | 공개 Rust 저장소 셋 이상을 정한 커밋에서 `repo-atlas build`로 돌리고, 수치(함수, 엣지 종류별, 커맨드 그룹별, 테스트)를 기준 파일과 비교해 크게 바뀌면 알림. 주 1회 도는 CI 작업 파일 | `scripts/`, 새 `watch/`(대상 목록과 기준 수치), `.github/workflows/`, `docs/BUILD-GUIDE.md` | 대상 셋 이상의 기준 수치를 만들고, 같은 커밋으로 다시 돌리면 통과, 다른 커밋이나 바꾼 기준으로는 바뀐 수치를 읽기 쉽게 보이며 실패함을 보임. 저장소마다 걸린 시간 |
| 9-3 추출 보강 | 주기 작업(타이머 루프)을 내부 트리거 커맨드로, tonic 스트리밍 RPC(서버, 클라이언트, 양방향). extract-svc를 다른 crate의 고정 사례 목록(엔진, 모델, 터미널 화면, wasm 배치)에도 넣음 | `crates/atlas-extract`, `fixtures/extract-svc`, 다른 crate의 시험 파일 중 고정 사례 목록 | extract-svc에서 새 커맨드가 손으로 쓴 정답과 같음. 다른 고정 사례의 정답 파일과 mdBook 추출 결과는 그대로. extract-svc의 바뀐 정답 파일은 이유를 씀 |
| 9-4 앱 다듬기 | 터미널: 구간을 다시 바꾸면 진행 중인 계산을 버리고 새로 시작, 계산 중 옮긴 커서가 결과가 와도 그대로. 데스크톱: 파일 메뉴(열기, 최근 파일), 페이지 캐시 크기 제한 | `crates/atlas-tui`, `desktop/` | 56k에서 `[`를 연달아 세 번 눌러도 마지막 결과가 한 번 바꿀 때 시간의 1.2배 안에 나옴. 화면 정답 파일 그대로. 데스크톱 메뉴로 다른 파일을 열고 최근 파일이 남음(Xvfb에서 확인), 캐시가 정한 크기를 넘지 않음 |

## 3. 규칙 (네 묶음 공통)

- 새 crate와 npm 패키지는 2026-11-11 이전 판만. 모든 잠금 파일(루트, desktop, 고정 사례, viewer npm)이 이 조건을 지킴. crates.io와 npm 조회에는 일반 User-Agent(`repo-atlas-build (generic client)`)
- 정답 파일이 바뀌면 바뀐 곳을 열어 보고 이유를 결과 문서에 씀
- 측정값은 잰 것만 씀. 다른 에이전트와 같은 VM을 쓰므로 잴 때의 부하도 적음
- 한국어 문서는 stop-slop-ko 검사(`slop_scan.py --info`) WARN 0
- `scripts/check.sh` PASS. `desktop/`을 고치면 `scripts/check-desktop.sh`도 PASS
