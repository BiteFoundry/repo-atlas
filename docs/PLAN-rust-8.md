# Rust 전환 8단계 계획: CI에서 쓰기와 남은 것 정리

처음 설계의 "옮기는 순서"는 7단계(터미널 앱, 데스크톱 앱)까지다. 8단계는 그 설계에서 아직 하지 않은 것(CI에서 쓰기, 어댑터)과 3~7단계 결과 문서의 "남은 것" 가운데 실제로 쓸 때 걸리는 것을 묶는다.

- 범위: 검사 속도, CI용 이어 붙이기, tonic과 actix-web 어댑터, 터미널과 데스크톱 앱의 남은 지연, 라이선스 고지
- 범위 밖: 데이터 형식 `repo-atlas/1`(그대로 둠), 엔진 계산 규칙(정답 파일 그대로), 실시간 갱신, LLM 보강, 설치 파일과 서명 배포, 웹 화면의 첫 클릭 지연(6-3)
- 진행: 네 묶음은 고치는 crate가 서로 달라서 하위 에이전트가 각자 git worktree에서 나란히 진행하고, 끝난 뒤 main에 차례로 합친다. 묶음마다 커밋하고, 결과는 `docs/result-8/8-N.md`에 쓴 뒤 합칠 때 `docs/RESULT-rust-8.md`로 모은다

## 1. 지금 상태 (56k 합성 데이터, 7단계 측정)

| 항목 | 지금 | 출처 |
|---|---|---|
| 검사(`validate`, 파싱 뺀 것) | 3.4초. 그중 함수 본문 해시 0.43초 | RESULT-rust-7 7-3 |
| `repo-atlas validate` 전체 | 6.1초 | RESULT-rust-7 7-3 |
| 데스크톱 첫 화면 | JSON 7.5초, pack HTML 3.7초 | RESULT-rust-7 7-3 |
| 터미널에서 비교 구간 바꾸기 | 0.72~0.79초, 그동안 화면이 멈춤 | RESULT-rust-7 7-2 |
| 커밋 히스토리 넣기 | 범위 전체를 매번 다시 색인 | RESULT-rust-5 |
| 어댑터 | axum, clap, wasm_bindgen. tonic, actix-web 없음 | RESULT-rust-5 |

## 2. 네 묶음

| 묶음 | 내용 | 고치는 곳 | 끝난 기준 |
|---|---|---|---|
| 8-1 검사 속도 | `atlas_model::validate`에서 시간이 드는 곳을 찾아 줄임. 검사 규칙과 메시지는 그대로 | `crates/atlas-model` | 56k 검사(파싱 뺀 것) 1초 이내. 모든 고정 사례와 `fixtures/validate` 사례, 56k의 검사 결과(텍스트와 JSON)가 바이트 단위로 같음 |
| 8-2 CI 이어 붙이기 | `repo-atlas build --append <기존 데이터>`: 데이터의 마지막 커밋 뒤 first-parent 커밋만 색인해 커밋을 더함 | `crates/atlas-extract`(history, git), `crates/atlas-cli`(build) | 시험용 git 저장소에서 `--commits A..C`로 한 번에 만든 데이터와, `A..B`로 만든 뒤 `--append`로 C까지 더한 데이터가 바이트 단위로 같음. 마지막 커밋이 HEAD의 조상이 아니면 이유를 보이고 실패 |
| 8-3 어댑터 | tonic(gRPC 서비스 메서드)과 actix-web(라우트) 커맨드 찾기 | `crates/atlas-extract/src/adapters.rs`, 새 고정 사례 `fixtures/extract-svc/` | 새 고정 사례에서 두 프레임워크의 커맨드와 핸들러가 정답 데이터와 같음. 기존 고정 사례(extract-mini 등)의 정답 파일은 그대로 |
| 8-4 앱 마무리 | 터미널: 비교 구간 바꾸기가 화면을 멈추지 않게. 데스크톱: 한 번 만든 페이지를 캐시에 두고 다시 열 때 씀. 라이선스 고지(글꼴 OFL-1.1, 실행 파일에 들어가는 crate) | `crates/atlas-tui`, `desktop/`, 고지 파일 | 56k에서 구간을 바꾸는 키 처리 50ms 이내(계산 중 표시, 끝난 화면은 지금과 같음). 데스크톱에서 같은 56k JSON을 두 번째 열 때 첫 화면이 pack HTML을 열 때와 0.3초 안쪽. 고지 파일이 있고 README에서 찾을 수 있음 |

## 3. 규칙 (네 묶음 공통)

- 새 crate와 npm 패키지는 2026-11-11 이전 판만. crates.io 조회에는 일반 User-Agent(`repo-atlas-build (generic client)`)
- 동작이 바뀌어 정답 파일이 바뀌면 바뀐 곳을 열어 보고 이유를 결과 문서에 씀
- 측정값은 잰 것만 씀. 못 잰 것은 못 쟀다고 씀
- 한국어 문서는 stop-slop-ko 검사(`slop_scan.py --info`) WARN 0
- `scripts/check.sh` PASS. `desktop/`을 고치면 `scripts/check-desktop.sh`도 PASS
