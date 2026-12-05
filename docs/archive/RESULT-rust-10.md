# Rust 전환 10단계 결과: 클릭 반응, 진입점과 엣지 정확도, 큰 실제 저장소, 상태 차트

계획: `docs/PLAN-rust-10.md`. 측정은 2026-11-25~26, 이 저장소의 개발 VM에서 함.

## 진행

- 네 묶음을 하위 에이전트 넷이 각자 git worktree에서 나란히 진행함(37분~2시간 2분). 끝난 차례대로 10-4, 10-2, 10-1, 10-3을 main에 옮김(cherry-pick)
- 10-3이 큰 저장소 uv에서 진입점을 거의 못 찾는 것을 알려 와서, 고치는 묶음 10-5를 하나 더 두고 에이전트 하나에 맡김(33분)
- 충돌 셋을 손으로 풂. `viewer/src/app/graph.ts`(10-1의 클릭 처리와 10-4의 지도 표시 훅, 둘 다 남기고 훅은 강조를 다시 쓴 뒤 부름), `crates/atlas-cli/src/main.rs`(10-4의 `--statechart`, `--data`와 10-3의 `--jobs`), `README.md`. 그 뒤 뷰어를 다시 빌드함
- 아래 10-1~10-5 절은 각 에이전트가 쓴 결과이고, 시간은 다른 에이전트가 빌드하던 중에 잰 것이 많음. 합친 뒤 다른 일이 없을 때 다시 잰 값을 먼저 둠

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 10-1 클릭 반응 | 56k 지도에서 첫 클릭을 포함한 클릭이 100ms 이내, 첫 화면 1.5초 유지, 화면 비교 그대로 | 거의 지킴. 10-1의 측정(144번)에서는 모두 100ms 안. 합친 뒤 다시 재니 25번 중 첫 클릭 한 번이 116ms. 데스크톱(WebKitGTK, Xvfb)은 91~224ms로 못 지킴 |
| 10-2 진입점과 엣지 정확도 | 감시 대상 넷의 진입점 누락 0, 엣지 정확도 95% 이상, 미해결 호출 보고 | 누락 0(정답 목록 56개). 엣지는 무작위 50개에서 97.9%. 다만 전달 impl(`&T`, `Arc<T>`)로만 닿는 dyn 엣지 2개를 판정에서 뺀 값이고, 틀린 것으로 세면 94.0%. 보고서에 `unresolvedCalls`와 비율 |
| 10-3 큰 실제 저장소 | 20만 줄 이상 저장소에서 모든 단계가 끝까지 돎, 10분 또는 16GB를 넘으면 원인 | uv(약 59만 줄)에서 모든 단계가 돎. 메모리는 최대 7.6GB. 빈 `target/`에서 `build` 한 번이 605초로 10분을 조금 넘음. rust-analyzer 색인이 한 코어로 도는 시간이라 우리 쪽에서 줄일 수 없음. 히스토리용 `--jobs`를 더함 |
| 10-4 상태 차트 | 손으로 쓴 산출물로 상태, 전이, 매핑, 보고가 정답과 같음, `statechart` 없는 데이터는 그대로 | 지킴. `fixtures/statechart-strata`: 상태 6, 전이 8, action 6(매핑 안 된 것 1, 경로 밖 1), 불변식 2, 버그 경로 4단계 |
| 10-5 큰 저장소의 진입점(추가) | uv에서 `bin:uv`가 대부분에 닿고 clap 서브커맨드가 커맨드가 됨 | 지킴. `bin:uv`가 닿는 함수 1개에서 5,590개(73.5%)로. 커맨드 7개에서 85개로, 손으로 쓴 정답 목록 90개 대비 누락 0 |

## 합친 뒤 다시 잰 값 (부하 평균 0.6~1.7)

| 항목 | 9단계 끝 뷰어 | 10단계 |
|---|---|---|
| Chromium, 56k 커맨드 목록(페이지 맨 앞에 넣은 스크립트가 `#catalog button.cmd`가 생기는 때를 잼, 번갈아 6번) | 1,266~1,688ms | 1,257~1,499ms |
| Chromium, 56k 지도 노드 클릭(`probe56.js`, 5번 열어 5번씩) | 재지 않음(8단계 끝에 80~162ms) | 첫 클릭 82~116ms, 그 뒤 30~54ms |
| 데스크톱, 56k pack HTML을 열고 커맨드 목록까지(번갈아 3번) | 2,229~2,385ms | 2,263~2,417ms |
| Chromium, uv 커맨드 목록 / 지도 열기 / 노드 클릭(5번) | | 1,215~1,217ms / 114~186ms / 첫 클릭 45~65ms, 그 뒤 30~46ms |
| 데스크톱, uv pack HTML을 열고 커맨드 목록까지(3번) | | 1,868~2,051ms |
| uv `validate` / `pack` | | 0.31초, 68MB / 0.88초, 126MB. HTML 3.4MB |

- 9단계 끝 뷰어는 44036a4의 `viewer/template.html`과 `viewer/dist`를 꺼내 지금 실행 파일의 `pack --template`로 같은 데이터를 패킹함. 첫 화면은 두 판이 같은 범위이고, 9단계 결과(1.08~1.21초)보다 둘 다 느림. 그날 VM 상태 차이로 봄
- 56k 첫 화면 1.5초는 6번 모두 지켰지만 여유가 없음
- uv는 10-5 뒤 커맨드가 85개가 되어, 10-3이 7개일 때 잰 값(Chromium 408~591ms, 데스크톱 1.38~1.48초)보다 첫 화면이 느려짐. 그래도 56k보다 빠름
- 터미널에서 uv를 다시 재지 못함. 10-5의 uv 데이터는 스냅샷이 하나인데 `crates/atlas-tui/examples/timing.rs`는 히스토리가 있는 데이터를 전제로 함(비교 단계를 재다 `snapshot 2 of 1`로 멈춤). 10-3이 히스토리가 있는 uv 데이터(10-5 전 추출)로 잰 값은 열기 88ms, `[` 가운데 값 28ms

## 합치면서 한 것

- 10-2의 엣지 판정표를 `docs/RESULT-rust-10-edges.md`로, 10-5의 uv 정답 목록을 `watch/large/uv-expected.json`으로 옮김(`docs/result-10/`은 지움)
- 10-3이 고친 추출(한 파일 안 같은 경로 함수의 `#2`, proc-macro 함수 이름)과 10-5의 추출 변경 뒤에도 감시 네 저장소의 수치는 `watch/baseline.json`과 같아 기준을 다시 만들지 않음

### 확인

- `scripts/check.sh` PASS(10-5까지 합친 main), `scripts/check-desktop.sh` PASS
- 웹 화면: 고정 사례 넷(strata, synth-small, extract-mini, extract-svc)을 합친 main으로 패킹해 화면 비교 항목 855개를 headless Chromium에서 돌림. 10단계 시작 커밋에서 만든 기준과 모두 같음, 콘솔 로그 0
- 상태 차트 탭: 10-4의 확인 스크립트를 합친 main에서 돌려 표시 함수, 버그 경로, 탭 전환이 10-4의 결과와 같음. 다른 곳은 버그 경로 제목 한 줄뿐이고 10-4가 그 측정 뒤에 문구를 바꾼 것
- 실제 저장소 감시: 네 저장소 모두 기준 안(종료 0), 진입점 정답 목록 대비 누락 0
- 뷰어 wasm: 새 대상 폴더에서 다시 빌드해 커밋된 `viewer/dist`와 같음
- 잠금 파일: 루트 146개, desktop 416개, extract-mini 111개, extract-svc 145개, npm 110개 모두 2026-11-11 이전 판

## 10단계 10-1 클릭 반응 결과

측정은 모두 2026-11-26, 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음의 에이전트가 같은 VM을 쓰던 때라 이전 판과 새 판을 번갈아 돌려 같은 때의 값끼리 비교함. 표마다 잴 때의 부하 평균(`/proc/loadavg`의 1분 값)을 적음.

### 기준

| 기준 | 결과 |
|---|---|
| 56k, 커맨드 범위 지도에서 노드 클릭부터 두 프레임 뒤까지 100ms 이내(첫 클릭 포함) | 지킴. 3번씩 두 방식으로 72번 클릭해 모두 100ms 안. 첫 클릭 47~98ms, 나머지 24~70ms(부하 3.1~4.0). 이전 판은 같은 때 72번 중 33번이 100ms를 넘음(최대 208ms) |
| 56k, 저장소 전체 지도에서 같은 조건 | 지킴. 72번 모두 11~33ms. 이전 판도 13~34ms |
| 첫 화면(커맨드 목록) 1.5초 이내 | 지킴. 새 판 14번 중 13번 1,218~1,309ms, 한 번 2,103ms(아래 설명). 이전 판 14번 1,230~1,288ms |
| 고정 사례 넷 화면 비교 | 지킴. strata 234, synth-small 230, extract-mini 171, extract-svc 220개 모두 기준과 같음. 콘솔 로그 0 |
| golden.mjs, `scripts/check.sh` | PASS. 정답 파일 바뀐 것 없음 |

### 바꾼 것

모두 `viewer/` 안. 엔진 계산과 데이터 형식, wasm, desktop은 그대로임.

- 그래프 SVG 크기를 px로 줌(`graph.ts`의 `bindGraph`). `#gsvg`가 100%로 크기를 받으면 SVG를 한 번 배치한 뒤의 페이지 전체 배치마다 SVG 안의 글자 약 1,980개를 모두 다시 배치해 40~70ms가 듦. 감싸는 `.gwrap`을 ResizeObserver로 보고 그 크기를 px로 넣으니 이 일이 없어짐. 크기가 0일 때(숨김)는 비워 CSS 값을 따름. CSS containment와 컨테이너 단위(cqw)는 효과가 없었음
- 화살촉을 SVG marker 대신 경로로 그림. marker가 달린 선은 다시 칠할 때 비싸고, 선마다 `opacity`를 주면 효과 노드가 수천 개 생겨 레이어 나누기가 느려짐. 화살촉은 marker와 같은 모양(끝점에서 선 굵기의 6.3배 뒤가 밑변, 반폭 2.8배)으로 계산함. 노드가 많은 지도(`FADE_LIMIT` 초과)는 화살촉을 색과 상태별로 묶어 경로 몇 개로 그리고, 서로 겹치는 화살촉은 다른 경로로 나눔. 작은 지도는 선마다 바로 뒤에 화살촉 경로를 둠
- 흐리게 하기를 선에서는 `stroke-opacity`, 화살촉에서는 `fill-opacity`로 바꿈. 노드는 그대로 `opacity`
- 클릭 때 바뀐 것만 씀. 노드, 선, 미니맵의 이전 상태를 배열에 두고 상태가 달라진 요소의 class만 고침. 인접 목록은 배치마다 한 번 만들어 둠
- 선의 `<title>`(마우스를 올리면 뜨는 설명)을 처음 마우스가 올라갈 때 만듦. 글은 이전과 같음(strata 선 36개로 확인). 선마다 있던 data 속성도 뺌
- 뒤에서 조금씩 그리는 일(커맨드 목록 통계, 숨은 영향 화면)을 입력 뒤 1초 동안 미룸(`later.ts`의 `afterPaint`, `progressive`에 background 인자). 이 일 한 번이 30~40ms라 클릭과 겹치면 클릭이 그만큼 늦어졌음
- 오른쪽 상세의 관련 커맨드 목록(56k에서 약 300줄)을 처음 40줄만 그리고 나머지는 100줄씩 이어 그림. 고정 사례는 커맨드가 19개 이하라 달라지는 것 없음
- spawn 선에 화살촉이 생김. 이전에는 `ar-spawn` marker가 없어 spawn 선만 화살촉 없이 그려졌음. 의도한 화면 변화임

### 측정

#### Chromium(headless, 1440x900), 56k

`synth3.json`을 이 worktree의 release `repo-atlas pack`으로 이전 뷰어와 새 뷰어 각각 패킹함. 새 페이지는 지금 커밋으로 다시 패킹해 바이트가 같은 것을 확인함. 클릭은 노드에 pointerdown, pointerup을 보낸 때부터 requestAnimationFrame 두 번 뒤까지. 커맨드 지도는 그래프 화면으로 바꾼 직후부터 12번, 저장소 전체 지도도 12번. 두 방식으로 잼. 대기 없음(지도가 나오자마자 첫 클릭, 클릭 사이 간격 없음)과 1.5초 기다린 뒤 400ms 간격.

| 판, 방식 | 첫 클릭(3번) | 나머지 클릭(33번) | 100ms 넘은 클릭 | 전체 지도 클릭(36번) | 첫 화면 | 그래프 열기 | 부하 |
|---|---|---|---|---|---|---|---|
| 이전, 대기 없음 | 164, 195, 194ms | 65~208ms | 20/36 | 33~34ms | 1,230~1,247ms | 514~587ms | 3.4~4.0 |
| 새, 대기 없음 | 64, 50, 98ms | 31~65ms | 0/36 | 32~33ms | 1,238~1,309ms | 360~700ms | 3.4~4.0 |
| 이전, 1.5초 뒤 400ms 간격 | 101, 108, 101ms | 56~153ms | 13/36 | 13~16ms | 1,263~1,287ms | 465~658ms | 3.4~3.7 |
| 새, 1.5초 뒤 400ms 간격 | 86, 51, 47ms | 24~70ms | 0/36 | 11~17ms | 1,231~2,103ms | 321~548ms | 3.1~3.9 |

- 가운데 값은 대기 없음에서 이전 102ms, 새 33ms. 간격을 둔 방식에서 이전 89ms, 새 42ms
- 첫 화면 2,103ms는 한 번뿐임. 첫 화면까지 새 판이 하는 일은 이전 판과 같음(입력이 없으면 뒤에서 그리는 일도 미루지 않음). 바로 이어 첫 화면만 번갈아 8번 다시 재니 새 판 1,218~1,274ms, 이전 판 1,245~1,288ms(부하 3.0~3.2). 이때 첫 클릭은 새 판 69~77ms, 이전 판 153~163ms
- 저장소 전체 지도의 노드는 크레이트 40개와 묶음 3개이고, 눌러도 강조만 바뀜. 두 판 모두 프레임 두 개 시간과 같음
- 세 묶음 모두 콘솔 로그와 외부 요청 0

작업 중 trace로 본 새 판 첫 클릭은 48~56ms(부하 약 1.8). 스타일을 다시 계산하는 요소가 6,072개에서 3,571개로 줄었음.

#### 데스크톱(WebKitGTK, Xvfb), 56k

이 worktree에서 `cargo build --release --locked --manifest-path desktop/Cargo.toml`로 빌드하고 `REPO_ATLAS_PROBE`로 같은 클릭 스크립트(1.5초 뒤 400ms 간격)를 돌림. 같은 실행 파일에 위 두 페이지를 번갈아 열었음.

| 판 | 커맨드 지도 12번 | 전체 지도 12번 | 부하 |
|---|---|---|---|
| 이전 | 188~310ms(2번) | 19~34ms | 3.7~5.1 |
| 새 | 91~224ms(2번). 두 번째 실행은 92~141ms | 17~34ms | 4.4~4.6 |

- 데스크톱에서는 100ms를 다 지키지 못함. 배치를 바로 하게 해서 나눠 재면 클릭 처리 12~17ms, 스타일과 배치 8~20ms(이전 판 21~31ms, 68~122ms)이고 그 뒤 두 프레임에 62~93ms가 걸림
- 클릭 없이 SVG 바깥선만 바꿔 지도를 다시 칠하게 하면 두 프레임에 새 판 85~128ms, 이전 판 139~200ms가 걸림. 아무것도 바꾸지 않으면 22ms. Xvfb에는 DRI3가 없어 WebKitGTK가 소프트웨어로 칠하고, 지도 전체를 다시 칠하는 시간이 남은 대부분임. GPU가 있는 실제 데스크톱에서는 재지 못함

### 화면 확인

- 화면 비교(`screencmp.mjs`)는 네 고정 사례 모두 기준 파일과 같음. 정답 파일(golden)은 바뀐 것 없음
- 픽셀로도 비교함. 고정 사례는 strata, synth-small의 처음, 클릭, 전체, 강조 끔 화면을 밝은 테마와 어두운 테마로 찍음. 8% 넘게 다른 픽셀은 화면마다 0~49개이고 모두 선과 화살촉 가장자리의 안티에일리어싱. 확대해 보면 화살촉 모양과 위치가 같음
- 56k는 1440x900 기본 화면에서 8% 넘게 다른 픽셀 1개. 전체를 맞춘 화면에서는 20% 넘게 다른 픽셀 5개. 큰 지도는 화살촉을 모든 선 위에 그려 겹치는 곳의 순서가 조금 다름. 확대해도 눈에 띄는 차이는 없음

### 남은 것

- 데스크톱(WebKitGTK)은 소프트웨어 렌더링에서 지도 전체를 다시 칠하는 시간 때문에 100ms를 넘는 클릭이 있음. 칠할 범위를 줄이려면 선을 여러 층으로 나누거나 캔버스로 그리는 큰 변경이 필요함
- 화면 비교 기준 파일(base10)은 구조만 보고 픽셀은 보지 않음. spawn 화살촉처럼 그림만 바뀌는 변화는 위 픽셀 비교로만 확인함
- 의존성은 더하지 않음. 잠금 파일은 바뀌지 않음

## 10-2 진입점과 엣지 정확도 결과

작업 폴더는 worktree `agent-a22d7eaaf2fe4b038`(branch main, 시작 커밋 `6b0ef17`)이다. 코드와 정답 목록은 `7d08ed5`, 기준 수치와 이 문서는 그다음 커밋에 있다.

### 1. 바꾼 것

#### 진입점 정답 목록과 감시

- `watch/expected/<대상>.json` 넷을 새로 씀. 대상의 고정 커밋에서 라우터 정의, tonic 서비스 impl, clap 정의, Cargo.toml의 실행 파일을 읽고 진입점을 손으로 적음. tokio-console과 mdbook은 대상 저장소를 빌드해 `--help`의 서브커맨드 목록과도 맞춤
- 정답 수: mdbook 14(커맨드 11, 인라인 3), rust-playground 22(20, 2), tokio-console 11(10, 1), rustypaste 9(8, 1). 어댑터가 다루지 않는 진입점은 `outOfScope`에 이유와 함께 둠(clap `help`, xtask의 손으로 나누는 인자, recv로도 깨는 타이머 루프, 서버 구현이 저장소에 없는 Trace.Watch)
- `scripts/watch.mjs`: 정답 목록과 커맨드, `inlineHandlers`를 맞춰 놓침, 핸들러 다름, 더 찾음을 셈. 대상별 표와 "진입점 (정답 목록 대비)" 요약 표에 보임. 놓침이나 핸들러 다름이 있으면 종료 1(`--update`일 때도). `--expected <폴더>`, `--edge-sample`을 더함
- `watch/targets.json`: `entrypoints.*` 허용 0, 두 비율 허용 0.1%p

#### 추출기(crates/atlas-extract)

- axum `route("/x", get_or_post(h))`: 저장소 함수가 메서드 라우터를 만들면 그 함수 본문의 메서드를 동사로 씀. rust-playground의 `GET /meta/crates`, `POST /meta/crates`가 잡힘
- axum `fallback`, `fallback_service`, `nest_service`, `route_service`에 저장소 함수가 없으면 `inlineHandlers`에 `FALLBACK 파일:줄`, `SERVICE 경로 파일:줄`로 남김. 인라인 줄에 등록 줄 번호를 붙임
- clap derive 분기: `Some(Cmd::X)`, `Ok(…)`로 감싼 패턴, 참조와 괄호 패턴, `impl` 안의 `Self::X`를 봄. tokio-console `gen-completion`, xtask `gen-proto`, `check-docs-images`가 잡히고 `gen-config`는 인라인으로 남음
- 시험 함수 안에서 만든 axum 라우터와 actix-web App은 진입점으로 세지 않음. rustypaste의 라우트가 11에서 7로 줄었음(시험 App이 같은 핸들러를 4번 더 등록하고 있었음)
- 미들웨어: `layer`, `wrap` 인자 안에 값으로 넘긴 함수만 셈. 인자 안에서 부른 함수는 call 엣지로 둠
- dyn 엣지: 부르는 쪽 crate와 구현 crate를 함께 담는 workspace 패키지가 없으면 잇지 않음(`cargo metadata`의 일반 의존성으로 `Package.deps`를 채움. 고정 사례의 workspace.json처럼 의존성이 없으면 거르지 않음)
- `#[cfg(test)] mod tests;`로 다른 파일에 둔 시험 모듈(`#[path]` 포함)의 함수를 TestOnly로 봄
- 보고서(`build --report`)에 `inferredEdgeRatio`, `callSites`(total, workspace, external, local, noSymbol, noDefinition), `unresolvedCalls`, `unresolvedCallRatio`, `unresolvedCallSites`를 더함. 정의는 BUILD-GUIDE 6장
- 색인에서 `local` 심볼 자리를 `Document.locals`로 남김(지역 변수에 담은 클로저 호출을 미해결과 나누려는 것)
- 단위 시험: `out_of_line_test_modules`, `ratios`, `dependencies_and_linkable_packages`를 새로 두고 `subcommands_and_exports`에 분기 패턴과 시험 모듈 경우를 더함

#### 문서

- `docs/BUILD-GUIDE.md` 2.1(시험 코드 범위), 2.2(새 어댑터 규칙), 6(엣지 표본 방법과 판정, 미해결 호출과 추론 비율의 정의), 7(진입점 단계, 새 키, 종료 규칙, 7.5 정답 목록)
- `docs/RESULT-rust-10-edges.md`: 엣지 109개(서로 다른 것 107개)의 판정표

### 2. 확인한 방법

- 진입점: 대상 저장소 코드를 읽어 정답 목록을 쓴 뒤, 시작 커밋 바이너리와 새 바이너리의 결과를 `watch.mjs --reuse`로 같은 목록에 맞춤
- 엣지: `--edge-sample`의 표본마다 대상 저장소의 그 줄과 둘레를 읽고 판정(`docs/RESULT-rust-10-edges.md` 2장)
- 고정 사례: `bash scripts/check.sh` PASS(fmt, clippy, 시험, 정답 파일, 뷰어 dist, 화면 비교). `fixtures/*/atlas-data.json`과 그것으로 만든 `pack` HTML 넷이 시작 커밋 바이너리와 바이트 단위로 같음
- mdBook 정답: `<scratch>/mdbook`을 `mdbook.scip`으로 시작 커밋과 새 바이너리로 각각 build해 데이터를 비교(4장)
- 잠금 파일: 새 의존성 없음. `Cargo.lock`과 `package-lock.json`은 시작 커밋과 같음

### 3. 측정

감시 전체 실행(새 바이너리 `7d08ed5`, release, 대상 저장소와 `target/`은 캐시에 있음): 2026-11-26 00:07:50 시작, 00:09:07 끝. 시작 uptime load average 5.56, 6.17, 5.40, 끝 3.19, 5.27, 5.15. 다른 에이전트 셋이 같은 VM을 씀.

| 대상 | 의존성 | 색인 | 추출 | build 전체 |
|---|---|---|---|---|
| mdbook | 0.8초 | 17.3초 | 0.1초 | 17.4초 |
| rust-playground | 0.7초 | 27.8초 | 0.0초 | 27.8초 |
| tokio-console | 0.6초 | 14.8초 | 0.1초 | 14.9초 |
| rustypaste | 0.5초 | 13.6초 | 0.0초 | 13.6초 |

- `/usr/bin/time -v` 벽시계 1:16.67, 최대 RSS 2,246,400 KB(rust-analyzer 색인 포함)
- 같은 코드에서 dyn 걸러내기와 시험 모듈 고침 전 바이너리로 돈 실행(2026-11-25 23:49에서 23:50, load 3.17에서 3.70): 벽시계 1:14.6, 최대 RSS 2.25 GB. 부하가 달라 두 실행의 시간 차이는 비교하지 않음

진입점(정답 목록 대비):

| 대상 | 정답 | 시작 커밋 놓침 | 시작 커밋 더 찾음 | 새 놓침 | 새 핸들러 다름 | 새 더 찾음 |
|---|---|---|---|---|---|---|
| mdbook | 14 | 3 | 2 | 0 | 0 | 0 |
| rust-playground | 22 | 4 | 0 | 0 | 0 | 0 |
| tokio-console | 11 | 4 | 0 | 0 | 0 | 0 |
| rustypaste | 9 | 1 | 1 | 0 | 0 | 0 |

- 시작 커밋에서 mdbook은 인라인 줄에 줄 번호가 없어 2개를 놓침과 더 찾음으로 함께 셌고 FALLBACK을 놓침. rust-playground는 `/meta/crates` 둘과 FALLBACK, SERVICE. tokio-console은 CLI 셋과 gen-config 인라인. rustypaste는 HEAD 인라인 줄(줄 번호)

미해결 호출과 추론 엣지(감시 대상, 새 바이너리):

| 대상 | 호출식 | workspace | external | local | noSymbol | noDefinition | 미해결 비율 | 엣지 | inferred | 추론 비율 |
|---|---|---|---|---|---|---|---|---|---|---|
| mdbook | 3220 | 707 | 2448 | 30 | 15 | 20 | 1.09% | 542 | 40 | 7.38% |
| rust-playground | 764 | 136 | 607 | 10 | 0 | 11 | 1.44% | 161 | 28 | 17.39% |
| tokio-console | 2841 | 767 | 2000 | 10 | 27 | 37 | 2.25% | 775 | 88 | 11.35% |
| rustypaste | 929 | 95 | 826 | 1 | 0 | 7 | 0.75% | 97 | 0 | 0.00% |

- noSymbol은 이번 빌드에서 꺼진 `cfg` 아래 코드(예: 다른 운영체제용 코드)의 호출. noDefinition은 derive나 매크로가 만든 impl(Clone, Default, snafu, prost Message)과 `include!`로 넣은 tonic 생성 코드로 가는 호출
- tokio-console의 inferred 88 중 86은 dyn, 2는 net

엣지 표본(`docs/RESULT-rust-10-edges.md`):

| 표본 | 엣지 | 맞음 | 건너뜀 | 틀림 | 맞음 / 전체 | 맞음 / (맞음 + 틀림) |
|---|---|---|---|---|---|---|
| 무작위 50 | 50 | 47 | 2 | 1 | 94.0% | 97.9% |
| 층화(대상과 종류별) | 59 | 56 | 1 | 2 | 94.9% | 96.6% |
| 합친 서로 다른 엣지 | 107 | 101 | 3 | 3 | 94.4% | 97.1% |

### 4. 정답 파일이 바뀐 곳

- 고정 사례(`fixtures/`): 바뀌지 않음. 화면 비교 정답도 그대로
- mdBook(`<scratch>/mdbook`, `mdbook.scip`) 데이터가 바뀜. 함수 352에서 349, 엣지 559에서 544(dyn 54에서 39), 조건 붙은 엣지 191에서 185, 시험 310개 중 2개의 진입 목록
  - 함수 3개(`mdbook_driver::mdbook::tests::<BoolPreprocessor as Preprocessor>`의 name, run, supports_renderer)가 빠짐. `crates/mdbook-driver/src/mdbook.rs`의 `#[cfg(test)] mod tests;`가 가리키는 시험 파일 안 코드라 그래프 밖으로 감. 그리로 가던 dyn 엣지 5개도 빠짐
  - dyn 엣지 10개가 빠짐: mdbook-driver의 `preprocess_book`, `preprocessor_should_run`, `is_default_preprocessor`, `with_preprocessor`에서 guide-helper의 GuideHelper와 mdbook-remove-emphasis의 RemoveEmphasis 구현(name, run)으로 가던 것. 두 crate는 mdbook-driver를 쓰는 별도 실행 파일이고, mdbook-driver를 쓰는 어느 패키지도 이 둘에 의존하지 않아 한 프로그램에 함께 들어갈 수 없음
  - 빠진 dyn 엣지 15개 중 6개가 `preprocess_book`의 조건 붙은 엣지라 조건 엣지가 6 줄어듦
  - 시험 `mdbook::tests::config_defaults_to_link_and_index_preprocessor_if_not_set`(진입 9에서 6)과 `mdbook::tests::preprocessor_sorted_by_name`(8에서 5)의 진입 목록에서 위 세 구현의 name이 빠짐
  - 커맨드 11개와 그 밖의 함수, call, spawn, chan 엣지는 그대로
- 보고서(데이터가 아님)의 인라인 줄에 `:줄`이 붙고 새 필드가 생김

### 5. 감시 기준 수치(watch/baseline.json)

`--reuse --update`로 다시 만듦. 모든 대상의 `tool.repoAtlas`가 `2d98959ac425`에서 `7d08ed579080`으로 바뀜. 새 키 `callSites`, `unresolvedCalls`, `unresolvedCallPct`, `inferredEdgePct`, `entrypoints.missing`, `entrypoints.handler`, `entrypoints.extra`가 대상마다 생김(값은 3장 표, 진입점 셋은 모두 0). 그 밖에 바뀐 수치:

| 대상 | 키 | 전 | 후 | 이유 |
|---|---|---|---|---|
| mdbook | adapters.inlineHandlers | 2 | 3 | serve 라우터의 `fallback(…)`(src/cmd/serve.rs:161)이 인라인으로 잡힘 |
| mdbook | functions | 351 | 348 | 다른 파일의 시험 모듈 안 BoolPreprocessor 구현 3개가 빠짐 |
| mdbook | edges.dyn, inferredEdges | 54, 55 | 39, 40 | 함께 링크될 수 없는 구현으로 가던 10개와 시험 구현으로 가던 5개가 빠짐 |
| mdbook | condEdges | 191 | 185 | 빠진 dyn 엣지 중 6개가 조건 붙은 엣지 |
| rust-playground | adapters.routes, commands, commandGroups.HTTP API, commandIds | 17, 18, 17, 18 | 19, 20, 19, 20 | `route("/meta/crates", get_or_post(meta_crates))`의 GET과 POST |
| rust-playground | adapters.inlineHandlers | 0 | 2 | `fallback`과 `nest_service("/assets", …)`(src/server_axum.rs:87, 88) |
| rust-playground | edges.mw | 16 | 없음(0) | `layer(Extension(config.github_token()))`의 github_token을 모든 핸들러의 미들웨어로 셌던 것. 지금은 serve의 call 엣지 하나. 같은 고침으로 serve에서 meta_crates로 가던 call 엣지가 핸들러 등록으로 바뀌어 call 수는 그대로 |
| tokio-console | adapters.subcommands, commands, commandGroups.CLI, commandIds | 0, 7, 없음, 7 | 3, 10, 3, 10 | `tokio-console gen-completion`, `xtask gen-proto`, `xtask check-docs-images`(Some(..) 패턴과 `Self::` 분기) |
| tokio-console | adapters.inlineHandlers | 0 | 1 | `tokio-console gen-config` 분기가 그 자리에서 코드를 씀(tokio-console/src/main.rs:41) |
| rustypaste | adapters.routes | 11 | 7 | 시험 함수가 만든 App의 등록 4개를 세지 않음 |
| rustypaste | edges.mw | 18 | 12 | `wrap(ContentLengthLimiter::new(…))`의 new를 핸들러 6개의 미들웨어로 셌던 것 |
| rustypaste | edges.call | 81 | 82 | 그 new가 main의 call 엣지로 남음 |
| rustypaste | testsWithoutEntry, validate.warnings.test_entry_empty | 4, 4 | 0, 없음(0) | 시험 App 등록을 진입점으로 쓰지 않게 되어, 시험 4개가 등록한 핸들러(index 등)가 그 시험의 진입 함수가 됨 |

다시 만든 뒤 `--reuse`로 돌린 결과는 네 대상 모두 "통과", 종료 0.

### 6. 10-2 기준 판정

| 기준 | 결과 |
|---|---|
| 감시 대상 넷의 진입점 누락 0(정답 목록 대비) | 맞춤. 네 대상 모두 놓침 0, 핸들러 다름 0, 더 찾음 0(정답 56개) |
| 엣지 정확도 95% 이상(고른 방법과 확인 방법을 씀) | 판정 규칙(전달용 구현을 거쳐서만 닿는 dyn은 건너뜀)으로 무작위 50개 97.9%, 층화 59개 96.6%. 건너뜀까지 틀림으로 세면 무작위 94.0%, 층화 94.9%로 95%에 못 미침. 틀림과 건너뜀은 모두 inferred dyn 엣지 |
| 기존 고정 사례와 mdBook 정답은 그대로이거나 이유를 씀 | 고정 사례는 그대로. mdBook 데이터는 4장의 이유로 바뀜 |
| 감시 기준 수치를 다시 만들고 바뀐 수치마다 이유 | 5장 |
| 보고서에 미해결 호출 수 | `unresolvedCalls`, `unresolvedCallRatio`, `inferredEdgeRatio`를 보고서와 감시에 넣음 |

### 7. 남은 것과 재지 못한 것

- dyn 엣지의 과대 근사: 일반화 함수(`IdData<T>`, `impl Tr for Arc<T>`, `impl Tr for &T`) 안의 trait 호출을 그 trait의 모든 구현으로 이음. 부르는 곳에서 타입 인자를 따라가야 고칠 수 있어 이번에는 고치지 않음. 엄격하게 센 정확도가 95%에 못 미치는 원인이 이것뿐
- `fallback(handler)`처럼 저장소 함수를 넘긴 fallback은 아직 커맨드로 만들지 않음(감시 대상에는 없음)
- 호출식 수에 매크로 인자 안의 호출(`format!`, `tokio::select!` 안)은 들어가지 않음
- `outOfScope`의 진입점(clap `help`, mdbook xtask의 손 인자, rustypaste 정리 스레드, rust-playground 캐시 루프와 websocket gc, tokio-console Aggregator::run 루프)은 세지 않음
- rust-playground와 rustypaste는 빌드해 `--help`를 보지 않았음(라우터와 `main`만 읽음. 둘 다 서브커맨드가 없음)
- 감시 실행은 대상 저장소와 `target/`이 캐시에 있는 상태에서만 돌림. 처음 받는 경우와 CI(`.github/workflows/watch.yml`)는 돌리지 않음
- 엣지 판정은 한 사람(작업자)이 했고 다른 사람이 다시 보지 않음

## 10-3 큰 실제 저장소 결과

계획: `docs/PLAN-rust-10.md`의 10-3. 공개 Rust 저장소 uv(astral-sh/uv)를 2026-11-11 이전 커밋에 고정해 받고, 받기부터 데스크톱 앱까지 단계마다 시간과 최대 메모리를 쟀다. 측정은 2026-11-25 23:33부터 2026-11-26 01:24까지 이 저장소의 개발 VM(8코어, 메모리 31GB)에서 했다. 다른 묶음 셋이 같은 VM에서 빌드하던 때라 표마다 잴 때의 부하(`/proc/loadavg`의 1분 값)를 적는다.

### 기준

| 기준 | 결과 |
|---|---|
| 큰 저장소 하나 이상에서 모든 단계가 끝까지 돎 | 지킴. uv(Rust 59만 줄)에서 받기, 의존성, `build`, `validate`, `pack`, `--commits`, `--append`, 웹 화면, 터미널, 데스크톱이 모두 끝남. 처음에는 `build`의 검사가 오류 22건으로 실패해 `pack`이 거부했음. 추출기의 함수 id와 이름을 고쳐 오류 0 |
| 단계별 시간, 최대 메모리, 데이터와 HTML 크기, 첫 화면과 클릭 시간의 표 | 아래 "측정값" |
| 10분이나 16GB를 넘는 단계는 원인을 찾아 줄이거나 이유를 씀 | 메모리는 모든 단계가 16GB 안(가장 큰 것은 `--commits`의 프로세스 트리 7.61GB, 그중 rust-analyzer 6.76GB). 시간은 색인이 넘음. 스냅샷 하나의 `build`가 처음(빈 `target/`) 604.9초로 10분을 조금 넘고, 히스토리는 커밋마다 다시 색인해 스냅샷 3개에 1,521.7초. 원인은 rust-analyzer `scip`이 한 스레드로 도는 것(아래 "색인이 오래 걸리는 이유"). 히스토리에는 `--jobs`(커밋 여러 개를 동시에 색인)와 target 폴더 함께 쓰기를 더함 |
| 56k 합성 데이터와 비교 | 아래 "56k 합성 데이터와 다른 점" |
| 다시 돌릴 수 있는 스크립트 | `scripts/scale-real.mjs`. 주간 감시에는 넣지 않음(스냅샷 하나가 10분 안에 늘 끝나지는 않음) |

### 대상

| 항목 | 값 |
|---|---|
| 저장소 | https://github.com/astral-sh/uv |
| 커밋 | `cb44dfa2757fbf52952119c0e4b55d2a3c9be4ec` (2026-11-10, "fix: preserve apostrophes in Windows activation paths (#23152)") |
| 받는 법 | `git fetch --depth 8`로 그 커밋과 first-parent 7개만. 이 저장소 밖(`--work` 폴더)에 받음 |
| Rust | 파일 764개, 590,146줄. `tests/` 폴더 아래가 273,579줄(46%). 가장 긴 파일은 `crates/uv/tests/lock/lock.rs` 49,006줄 |
| cargo workspace | crate 87개(데이터의 crate 수). 의존성 crate 653개, 받은 크기 813MB |
| 진입점 | clap derive CLI(`uv`, `uvx`, `uvw`)와 보조 실행 파일 넷 |
| 툴체인 | 이 저장소의 1.99.1과 그 rust-analyzer(1.99.1 58cf8f9). uv의 `rust-toolchain.toml`(1.99.0)은 쓰지 않음(`RUSTUP_TOOLCHAIN`) |

만든 데이터:

| 항목 | 스냅샷 하나(HEAD) | 히스토리(기준 + 커밋 3) |
|---|---|---|
| 함수 | 7,619 | 7,618(마지막 스냅샷) |
| 엣지 | 18,285 (call 17,095, dyn 1,134, spawn 56) | 18,280 |
| 커맨드 | 7 (모두 실행 파일) | 7 |
| 테스트 | 5,594 (단위 1,614, 통합 3,980) | |
| 함수가 있는 파일 | 572 | |
| 함수 본문 합 | 6.3MB, 가장 긴 함수 2,074줄 | |
| 한 함수에서 나가는 엣지 최대 | 156 | |
| 검사 | 오류 0, 경고 1,418 (요약 없음 1,312, 진입 함수 없는 테스트 105, 닿지 않는 함수 1) | 오류 0, 경고 1,421 |
| JSON | 14,906,416바이트 | 15,008,128바이트 |
| pack HTML | 3,444,949바이트(넣은 데이터 1.8MB) | 3,468,077바이트 |

### 측정값

시간은 벽시계 시간이다. 최대 메모리는 그 명령과 자식 프로세스 전부의 RSS 합을 200~250ms마다 잰 것의 최댓값이고, 괄호 안은 가장 큰 프로세스 하나다.

| 단계 | 시간 | 최대 메모리 | 부하 | 비고 |
|---|---|---|---|---|
| 저장소 받기 | 3.2초 | 0.04GB | 1.1 | `scale-real.mjs`, 56MB |
| 의존성 받기(`cargo fetch --locked`, 빈 `CARGO_HOME`) | 9.5초, 10.7초 | 0.39GB, 0.40GB | 11.1, 1.0 | 두 번 |
| `build` 처음(`target/` 비어 있음) | 604.9초 | 7.08GB (rust-analyzer 6.76GB) | 6.3에서 9.4 | 색인 601.0초, 추출 3.5초. 이때는 검사 오류 22건 |
| rust-analyzer `scip`만, 두 번째부터(`target/` 있음) | 476.1초, 499.5초 | 7.03GB, 7.05GB | 6.3에서 3.8, 3.6에서 10.5 | 두 번의 SCIP 파일(67MB)은 바이트 단위로 같음 |
| `build --scip`(추출과 검사만, 고친 추출기) | 9.9초 | 0.49GB | 7.9 | 추출 8.7초. 오류 0 |
| `validate` | 0.2~0.5초 | 0.07GB | 0.6~7.9 | |
| `pack` | 0.5~1.9초 | 0.13GB | 0.6~7.9 | JSON 14.9MB에서 HTML 3.4MB |
| `build --commits HEAD~3..HEAD~1`(스냅샷 3) | 1,521.7초 | 7.61GB (rust-analyzer 6.76GB) | 6.5에서 1.6 | 스냅샷마다 530.0, 494.4, 496.1초. 색인 합 1,505.2초, 추출 합 13.9초 |
| `build --append`(커밋 1) | 467.3초 | 7.14GB (rust-analyzer 6.74GB) | 1.6에서 1.2 | 기존 데이터 읽기 0.2초, 색인 462.3초, 추출 3.7초 |
| `validate`, `pack`(히스토리) | 0.2초, 0.5초 | 0.07GB, 0.13GB | 0.6 | HTML 3.5MB |
| 터미널(`atlas-tui`의 `timing` example, 히스토리) | 2.2초(전부) | 0.08GB | 1.1 | 열기 88ms(읽기 43, 앱 43, 첫 그리기 2), 키 109개 가운데 1.0ms 최대 6.1ms, 구간 바꿈 결과까지 최대 34ms, `[` 가운데 28ms, `[` 세 번 22ms |

웹 화면(headless Chromium, 1440x900, 3번씩). 커맨드 목록은 페이지 시작부터 `#catalog button.cmd`가 생길 때까지다(페이지 맨 앞에 넣은 스크립트가 잼). 지도와 클릭은 커맨드(앞에서 40개까지) 중 지도 노드가 가장 많은 것(`bin:uv-dev`, 닿는 함수 1,095개, 지도 노드 440)에서 쟀다. 클릭은 `pointerup`부터 두 프레임 뒤까지.

| 페이지 | 부하 | 커맨드 목록 | 지도 열기 | 노드 클릭 10번씩 | 전체 저장소 지도 | 그 지도의 클릭 |
|---|---|---|---|---|---|---|
| 스냅샷 하나 | 1.0~1.4 | 533~591ms | 342~391ms | 61~159ms, 가운데 124ms | 81~114ms | 13~28ms |
| 히스토리 | 1.1~1.6 | 408~455ms | 136~157ms | 46~116ms, 가운데 61ms | 63~80ms | 16~29ms |
| 스냅샷 하나(앞서 손으로 돌린 3번) | 2.3~2.9 | 326~566ms | 161~390ms | 57~161ms | 68~114ms | 7~31ms |

- 콘솔 오류와 외부 요청은 모두 0
- 100ms를 넘는 클릭이 있음(최대 161ms). 클릭 반응은 10-1의 몫이라 여기서는 고치지 않음

데스크톱 앱(Xvfb, WebKitGTK, 프로세스 시작부터 커맨드 목록이 보이고 두 프레임 뒤까지, 히스토리 데이터, 3번, 부하 0.9~1.0):

| 여는 것 | 시간 | 최대 메모리 |
|---|---|---|
| JSON 처음(앱의 페이지 캐시 없음. 읽기, 검사, 패킹 포함) | 1,541~1,866ms. 패킹 끝 429~486ms | 0.90~0.91GB |
| 같은 JSON 두 번째(캐시) | 1,350~1,470ms | |
| pack HTML | 1,376~1,476ms | 0.71~0.74GB |

- `XDG_CACHE_HOME`이 빈 폴더이면 처음 한 번 3초쯤 더 걸림(스냅샷 하나 데이터로 4,593ms, 4,677ms). WebKitGTK와 Mesa가 셰이더 캐시와 GStreamer 등록부를 그 폴더에 만드는 시간이고, 앱의 페이지 캐시만 지운 때는 1,820ms. 스크립트는 그래서 재기 전에 한 번 열어 두고 앱의 `pages` 폴더만 지운 뒤 잰다

### 색인이 오래 걸리는 이유

- `build`의 시간은 거의 전부 `rust-analyzer scip`이다. 추출은 3.5~14초, 검사와 패킹은 1초 안팎
- 두 번째 `scip`을 5초마다 잰 CPU 사용률: 처음 30초쯤은 86~393%(cargo metadata, 빌드 스크립트, proc-macro, 캐시 채우기), 그 뒤 끝날 때까지 약 465초는 100% 안팎(한 코어). 메모리는 그동안 4.7GB에서 7.0GB로 늘어남. rust-analyzer가 SCIP를 만드는 단계는 파일을 한 스레드로 차례로 돌며, `--num-threads`는 캐시 채우기에만 쓰임(`rust-analyzer scip --help`)
- 처음 `build`(604.9초)와 두 번째부터(476~500초)의 차이 100초 남짓은 rust-analyzer가 `cargo check`로 의존성의 빌드 스크립트와 proc-macro를 빌드하는 시간이다(aws-lc-sys, zstd-sys 같은 C 빌드 포함). 부하가 달라 정확히 나누지는 못함
- uv 쪽 원인: 59만 줄 중 46%가 `tests/` 아래 통합 테스트(`uv_snapshot!` 매크로로 된 긴 파일)다. 이 저장소의 데이터에서 테스트를 찾고 진입 함수를 잇는 데 이 파일들의 색인이 필요해 빼지 않았다(빼면 결과가 바뀜)
- 이 저장소에서 고칠 수 없는 것: rust-analyzer 안의 한 스레드 단계. 여러 rust-analyzer로 crate를 나눠 색인하는 방법은 프로세스마다 의존성 그래프 전체를 올려 7GB씩 들고, `scip` 명령에 crate를 고르는 옵션도 없어 하지 않음
- 그래서 스냅샷 하나의 `build`는 이 VM에서 8~10분이고, 처음 빌드와 부하가 겹치면 10분을 조금 넘음

### 바꾼 것

#### 추출기 (`crates/atlas-extract`, 따로 커밋)

uv의 처음 `build`가 검사 오류 22건으로 실패했고 `pack`이 그 데이터를 거부했다. 10-2가 같은 crate를 고치므로 두 곳만 작게 고쳤다.

| 오류 | 원인 | 고친 것 |
|---|---|---|
| `fn_duplicate` 13건 | 한 파일에서 같은 경로가 둘. 두 함수 안에 따로 둔 `struct Visitor`의 `impl Visitor for Visitor`(`config_settings.rs`, `version_specifier.rs`, `marker/tree.rs`), 그리고 rust-analyzer가 `impl uv_resolver::ResolverReporter for ResolverReporter`와 `impl uv_distribution::Reporter for ResolverReporter`의 메서드를 같은 심볼(`impl#[ResolverReporter][Reporter]…`)로 쓴 것(`reporters.rs`). 지금 규칙은 다른 파일끼리 겹칠 때만 `@파일`을 붙임 | `@파일`을 붙여도 그래프 함수의 id가 겹치면 둘째부터 적힌 차례대로 `#2`, `#3`을 붙임(`lib.rs`). 순서는 파일 안 정의 순서라 커밋이 바뀌어도 그 둘의 순서가 같으면 id가 같음. `docs/DATA-SCHEMA.md`의 id 규칙 한 줄에 적음 |
| `fn_field_missing` 9건 | `uv-macros`의 `#[proc_macro_derive(DebugNoInline)]`, `#[proc_macro_attribute]` 함수. rust-analyzer는 이 함수를 `DebugNoInline:`(meta 서술자)로 쓰고, 화면 이름을 만드는 `Symbol::display`가 빈 문자열을 냄 | 모듈 바로 아래의 meta, macro 서술자는 그 이름을 화면 이름으로 씀(`symbol.rs`). id는 그대로 `uv_macros::DebugNoInline`. 단위 시험에 두 경우를 더함 |

- 두 고침 모두 이전에 오류가 나던 경우만 바꾼다. 고정 사례 넷의 정답 파일, 감시 대상 넷의 기준 수치는 그대로(아래 "확인")

#### 히스토리 색인 (`crates/atlas-cli`)

| 바꾼 것 | 내용 |
|---|---|
| `build --jobs <N>` | `--commits`, `--last`, `--append`에서 커밋을 이어진 N묶음으로 고르게 나누고(5개를 3이면 2, 2, 1), 묶음마다 자기 worktree와 스레드에서 차례로 색인함. 스냅샷마다 따로 추출하고 바뀐 파일 목록(`git diff --numstat`)은 끝난 뒤 순서대로 붙이므로 결과는 `--jobs 1`과 같음. 기본 1. rust-analyzer가 N개 떠서 uv라면 7GB씩 듦 |
| target 폴더 함께 쓰기 | 히스토리 worktree에서 돌리는 rust-analyzer에 `CARGO_TARGET_DIR`로 대상 저장소의 target 폴더(`cargo metadata`의 `target_directory`)를 줌. 전에는 worktree마다 빈 `target/`이라 히스토리를 만들 때마다 의존성의 빌드 스크립트와 proc-macro를 다시 빌드했음. 사용자가 `CARGO_TARGET_DIR`을 정했으면 건드리지 않음 |
| worktree 경로 | 저장소 경로와 묶음 번호로 정한 같은 경로(`$TMPDIR/repo-atlas-wt-<해시>-<번호>`). 경로가 같아야 workspace crate의 check 결과도 다음 실행에서 다시 쓰이고, target 폴더에 실행마다 새 파일이 쌓이지 않음. 그 경로가 이미 있으면(같은 저장소를 동시에 돌리거나 죽은 실행이 남긴 것) 전처럼 프로세스 번호 경로를 씀 |
| SCIP 임시 파일 | 프로세스 번호 뒤에 순번을 붙임(동시에 도는 색인끼리 겹치지 않게) |

#### 측정 스크립트와 도구

| 파일 | 내용 |
|---|---|
| `scripts/scale-real.mjs` (새로) | 대상(지금 uv 하나, 40자리 커밋 고정)을 `--work` 폴더에 받고, 단계(clone, fetch, build, validate, pack, history, tui, web, desktop)마다 벽시계 시간과 프로세스 트리의 최대 RSS(200ms마다, `/usr/bin/time`의 최대값도 함께)를 재서 `<work>/out/<이름>/scale-report.json`, `scale-report.md`에 쓰고 표를 보임. 웹 화면은 내장 CDP 클라이언트로 headless Chromium을 띄움(Node 내장 `WebSocket`), 데스크톱은 `xvfb-run`과 `REPO_ATLAS_PROBE`. Node 내장 모듈만 씀. 작업 폴더가 이 저장소 안이면 시작하지 않음 |
| `crates/atlas-tui/examples/timing.rs` | 키 목록의 커맨드 필터(`f1`)에 맞는 커맨드가 uv에는 없어 목록이 빈 채로 커서 확인 단계에 들어가 패닉했고, 워커 스레드를 기다리며 멈춤. 커서 확인 전에 필터를 비우고 커서를 처음으로 둠. 측정용 example만 고침 |
| `README.md` | `build --jobs` 한 줄, 규모 확인에 스크립트 한 줄과 설명, 폴더 표 한 줄 |

돌리는 법:

```
cargo build --release -p atlas-cli
cargo build --release --manifest-path desktop/Cargo.toml        # 데스크톱 단계를 잴 때만
node scripts/scale-real.mjs --work ~/scale                      # 전부. 처음이면 45분쯤(색인 다섯 번)
node scripts/scale-real.mjs --work ~/scale --steps web,desktop  # 앞서 만든 데이터로 화면만
```

- 종료 코드 0은 모든 단계가 끝남, 1은 실패한 단계가 있음, 2는 사용법이나 준비 문제
- 의존성은 `<work>/cargo-home`에 받음(`--cargo-home inherit`이면 지금 설정). cargo와 git은 `repo-atlas-build (generic client)` User-Agent로 돎
- 이번 측정에서 `build`, `history`, `append`는 스크립트를 쓰기 전에 같은 방식(프로세스 트리 RSS 표본)의 도구로 따로 돌렸다. 스크립트로는 clone, fetch, validate, pack, tui, web, desktop을 돌렸다

### 56k 합성 데이터와 다른 점

합성 데이터(`synth3.json`, 함수 56,450, 커맨드 310, 커밋 101)를 같은 빌드로 같은 때 다시 쟀다.

| 항목 | uv | 56k 합성 |
|---|---|---|
| 함수, 엣지 | 7,619, 18,285 (함수당 2.4) | 56,450, 약 20만 (함수당 3.5) |
| 커맨드 | 7 | 310 |
| 테스트 | 5,594 | |
| JSON, pack HTML | 14.9MB, 3.4MB | 88.9MB, 11.1MB |
| `pack` | 0.5~1.9초, 0.13GB | 3.2초, 0.75GB (부하 1.7) |
| Chromium 커맨드 목록 | 408~591ms | 1,235~1,715ms (3번, 부하 1.7) |
| Chromium 지도 열기, 노드 클릭 | 136~391ms, 46~159ms | 192~218ms, 58~107ms |
| 터미널 열기, `[` 가운데 | 88ms, 28ms | 1,513ms, 925ms (부하 1.0) |
| 데스크톱 pack HTML, JSON 처음 | 1.38~1.48초, 1.54~1.87초 | 2.08~2.23초, 3.95~4.41초 (`RESULT-rust-9.md`, 다시 재지 않음) |
| 데이터 만들기 | 색인 8~10분, rust-analyzer 7GB | 합성이라 색인 없음 |

- 줄 수에 비해 함수가 적다. 59만 줄에서 그래프 함수 7,619개와 테스트 5,594개. 줄의 46%가 `tests/` 아래이고, 테스트 파일은 `uv_snapshot!`의 긴 기댓값 문자열이 대부분이다. 설계 기준(1.2M줄, 함수 약 5.6만)은 1,000줄에 함수 47개이고, uv는 그래프 함수 13개(테스트까지 22개)
- 엣지가 많지 않다. 함수당 2.4개로 합성(3.5개)보다 적고, 한 함수에서 나가는 엣지는 최대 156개
- 긴 파일과 긴 함수가 있다. 49,006줄 파일, 2,074줄 함수(6.3MB 코드 중). 화면과 터미널에서 이것 때문에 느려진 곳은 보지 못함
- 커맨드가 적고 닿는 함수가 적다. 커맨드는 실행 파일 일곱뿐이고, 함수 7,619개 중 6,323개는 어느 커맨드에서도 닿지 않음. 그래서 화면은 합성보다 가볍다. 아래 "남은 것"의 진입점 문제 때문이라 진입점을 고치면 지도와 영향 범위는 커짐
- 데이터를 만드는 비용이 거의 전부 색인이다. 합성 측정에는 없던 단계이고, 메모리도 이 단계만 GB 단위(나머지는 1GB 안)

### 확인

- `scripts/check.sh` PASS(01:20, 부하 1.4). `viewer/dist`는 바뀌지 않음
- 정답 파일: 바뀐 것 없음. 고정 사례 넷의 화면 비교 항목을 이 빌드로 패킹해 돌림: strata 234, synth-small 230, extract-mini 171, extract-svc 220개 모두 main(6b0ef17) 기준과 같음, 콘솔 로그 0
- 실제 저장소 감시: `node scripts/watch.mjs`(새 작업 폴더) 네 저장소 모두 기준과 같음, 종료 0(01:24, 부하 2.7)
- `--jobs`와 target 폴더 함께 쓰기의 결과: mdbook(`cca0f83`, `--last 3`, 스냅샷 4)을 main 빌드, 새 빌드, 새 빌드 `--jobs 3`, 새 빌드 한 번 더로 만들어 네 파일이 바이트 단위로 같음. 이때 `--jobs 3`은 묶음을 `div_ceil`로 나누던 판이라 실제로는 두 묶음(2, 2)이었고, 고르게 나누도록 고친 뒤에는 `crates/atlas-cli/tests/cli.rs`의 `append_gives_the_same_bytes_as_one_full_build`에 더한 시험이 스냅샷 5개를 `--jobs 3`(2, 2, 1)으로 만들어 차례로 만든 것과 바이트 단위로 같음을 봄
- mdbook 시간(부하 3.1~3.8): main 빌드 73.5초, 새 빌드 72.4초, `--jobs 3`(두 묶음) 35.3초, 새 빌드 한 번 더 90.5초. 가장 큰 프로세스는 모두 1.83GB. 새 빌드 한 번 더는 첫 스냅샷이 14.8초(target 폴더와 worktree 경로를 다시 씀, 앞의 세 번은 24.8~27.0초)였지만 나머지 스냅샷이 23.7~30.7초로 앞(15.0~16.3초)보다 느렸다. 부하 차이로 보이고 되풀이해 재지는 않아, 함께 쓰기로 빨라진 시간은 첫 스냅샷의 약 10초만 말할 수 있음
- uv의 `--append`(467.3초)는 `--commits`가 쓴 같은 worktree 경로와 target 폴더를 다시 썼다. `--commits`의 첫 스냅샷(530.0초)과의 차이가 그 몫인지는 부하가 달라 가르지 못함

### 정답 파일과 화면 파일

바뀐 정답 파일, 화면 비교 항목, 터미널 화면 파일은 없다. 추출기 고침은 고정 사례와 감시 대상 넷에 없는 경우(한 파일 안의 같은 경로, proc-macro 함수)만 바꾼다.

### 시험하지 못한 것과 남은 것

- uv에서 `--jobs 2` 이상은 돌리지 않음. 다른 묶음이 같은 VM을 쓰는 동안 큰 색인을 둘 띄우지 말라는 지시 때문. 메모리는 rust-analyzer 하나가 6.7GB(프로세스 트리 7.0~7.6GB)이므로 둘이면 15GB 안팎으로 어림하지만 재지 않았음
- 스냅샷 하나의 색인 8~10분은 줄이지 못함(rust-analyzer 안의 한 스레드 단계). 히스토리는 커밋 수만큼 걸리고 `--jobs`로 나눌 수 있을 뿐임. 커밋이 `.rs`와 Cargo 파일을 건드리지 않을 때 앞 스냅샷을 다시 쓰는 방법은 `include_str!`나 빌드 스크립트가 읽는 파일 때문에 결과가 같다고 보장하기 어려워 넣지 않음
- 주간 감시(`watch/targets.json`)에는 넣지 않음. 스냅샷 하나가 이 VM에서 476~605초라 10분 안에 늘 끝나지는 않음
- uv의 진입점이 적게 잡힘(10-2의 몫이라 고치지 않음). `crates/uv/src/bin/uv.rs`의 `main`은 `uv::main`(`crates/uv/src/lib.rs`, `use uv::main as uv_main`)을 부르는데, rust-analyzer가 라이브러리와 실행 파일 셋의 `main`을 같은 심볼로 써서 호출이 자기 자신으로 풀리고 엣지가 없어짐. 그래서 `bin:uv`가 닿는 함수가 1개뿐이고, clap derive 서브커맨드(`uv pip install` 등)도 커맨드로 나오지 않음. 함수 6,323개가 어느 커맨드에서도 닿지 않는 것은 이 때문
- 화면 시간은 headless Chromium과 Xvfb의 소프트웨어 그리기 기준. GPU 브라우저와 실제 화면의 데스크톱은 재지 않음
- 20만 줄 이상의 두 번째 저장소(axum, actix-web, tonic이 있는 것)는 하지 않음. 색인이 이 VM에서 저장소마다 수십 분이라 시간 안에 하나만 함
- 측정 중 다른 에이전트의 빌드로 부하가 0.6~11이었다. 표의 시간은 그 부하에서 한 번 또는 세 번 잰 값

### 이 묶음 밖에서 고친 파일

- `crates/atlas-extract/src/lib.rs`, `crates/atlas-extract/src/symbol.rs`: 위 "추출기". 따로 커밋함
- `docs/DATA-SCHEMA.md`: id 규칙 한 줄에 `#2` 규칙을 더함
- `crates/atlas-tui/examples/timing.rs`: 측정용 example의 패닉

## 10-4 상태 차트 결과

계획: `docs/PLAN-rust-10.md`의 10-4. 측정은 모두 2026-11-25~26, 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음의 에이전트 셋이 같은 VM을 쓰던 때라 잴 때의 부하 평균(`uptime`의 1분 값)을 함께 적음.

### 기준

| 기준 | 결과 |
|---|---|
| 손으로 쓴 statechart 산출물과 trace로 만든 고정 사례에서 상태, 전이, 매핑, 보고가 정답과 같음 | 지킴. `fixtures/statechart-strata/`에서 상태 6, 전이 8, action 6(매핑 5, 매핑 없음 1), 규칙 2, 버그 경로 4단계, 경로 밖 action 1. 만든 `statechart`와 엔진 보고가 손으로 쓴 `expected.json`과 같음(`cargo test`의 extract, engine, cli 시험) |
| `statechart`가 없는 데이터의 정답 파일 그대로 | 지킴. strata, synth-small, extract-mini, extract-svc의 `golden/`은 바뀐 것 없음. `golden.mjs --check` PASS |
| `statechart`가 없는 데이터의 화면 비교 항목 그대로 | 지킴. 234, 230, 171, 220개 모두 같음(`base10-*.json` 대비 다른 항목 0, 콘솔 로그 0). 네 사례 모두 `상태 차트` 탭과 그 스타일, 패널이 페이지에 없음 |
| `statechart`가 없는 데이터는 지금과 똑같이 읽히고 검사되고 묶임 | 지킴. 네 사례를 새 실행 파일과 main 체크아웃에 있던 release 실행 파일(11-25 17:40 빌드)로 각각 `pack`해 `atlas-data`, `atlas-code` 태그가 바이트 단위로 같음. 검사 사례 59개의 기대 결과도 그대로 |

### 바꾼 것

#### 데이터 형식과 검사 (`crates/atlas-model`)

- `Atlas`에 선택 필드 `statechart`. 없으면 직렬화에서 빠지므로 묶은 형식(packed)도 그대로이고, 있으면 묶은 형식에 그대로 실려 뷰어까지 감
- 형식은 `{name, variables?, states, transitions, actions, invariants?, bug?}`(`docs/DATA-SCHEMA.md` 11장). 상태 id는 TLC 지문이라 숫자로만 되어도 됨
- 검사 코드 9개. 오류 `sc_state_duplicate`, `sc_state_unknown`, `sc_action_duplicate`, `sc_action_unknown`, `sc_fn_unknown`, `sc_test_unknown`, `sc_bug_invalid`, 경고 `sc_init_missing`, `sc_action_unmapped`. 필드 표에도 넣어 `field_unknown`, `field_type_invalid`, `field_missing`이 상태 차트 안에서도 잡힘
- 검사 사례 15개를 더함(`scripts/make-validate-cases.mjs`, 59개에서 74개). 기존 59개는 바뀐 것 없이 그 사이에 끼워 넣기만 함
- 검사를 통과한 데이터가 항상 타입 있는 레코드로 읽히는지 보는 시험을 상태 차트가 있는 사례로도 돌림(1,639가지 중 179가지가 검사 통과, 모두 읽힘). 기존 시험(1,089가지)은 그대로

#### 읽기 (`crates/atlas-extract/src/statechart.rs`, 새 모듈)

- SPEC.tla: `MODULE`, `VARIABLES`, action(본문에 `'`나 `UNCHANGED`가 있는 맨 앞 정의, 명세 순서), `INVARIANT`(주석 줄과 SPEC.cfg). 중첩 주석과 문자열은 지우고 읽음
- graph.dot: 의존성 없이 직접 쓴 토크나이저. TLC `-dump dot,actionlabels` 형식(지문 id, `style = filled` 시작 상태, `cluster_legend` 범례)과 따옴표, `+` 이어 붙이기, HTML 라벨, 포트, 연쇄 엣지를 읽음
- report.md: TLC 오류 경로의 변수 값으로 상태를 찾거나, `버그 경로: A -> B` 줄을 시작 상태에서 따라감
- trace.json: `docs/BUILD-GUIDE.md` 4.2에 형식을 정함. 함수는 함수 id나 SCIP 심볼, 규칙은 함수나 테스트 이름
- 문제는 고정 코드 15개(`sc_file_missing`, `tla_*` 2, `dot_*` 3, `trace_*` 5, `bug_*` 3)로 모아 한 번에 보임

#### 보고 (`crates/atlas-engine/src/statechart.rs`, `crates/atlas-cli`)

- `chart_report`: 마지막 스냅샷의 엔진으로 매핑 안 된 action, 전이가 없는 action, 검사 없는 규칙, 경로 밖 action(구현 함수의 촌수 목록이 빈 것)을 셈. 기존 계산은 건드리지 않고 `View::kinship`만 씀
- `repo-atlas build <폴더> --statechart <폴더>`, 데이터만 있을 때 `build --data <파일> --statechart <폴더>`. 문제가 있으면 `ERROR 코드 문장`을 보이고 종료 2, 파일은 쓰지 않음
- `--append`는 있던 `statechart`를 그대로 두고, `--statechart`를 함께 주면 새로 만든 것으로 바꿈
- `--report` JSON의 `statechart` 키는 상태 차트가 있을 때만 생김. 없으면 보고서 바이트도 그대로

#### 화면 (`viewer/src/app/chart.tsx`, 새 파일)

- 데이터에 `statechart`가 있을 때만 탭, 패널, 스타일을 페이지에 넣음. 주소 `#chart`
- 상태와 전이는 그래프 지도와 같은 `ENG.layout`(atlas-layout)으로 그림. 층은 시작 상태에서 몇 걸음인지. action 이름표는 그려진 선을 따라 상태 상자와 다른 이름표를 덮지 않는 자리를 찾아 둠
- 전이를 누르면 구현 함수를 가장 많이 품은 커맨드의 그래프 지도로 가서 함수에 보라색 테. 어느 커맨드에서도 닿지 않으면 전체 저장소 지도로 감. 구현 함수가 없는 전이는 차트에 남아 "trace.json에 이 action을 구현하는 함수가 없습니다"를 보임
- 함수 상세에 "이 함수가 구현하는 전이"와 버그 경로 표시. 누르면 차트로 돌아가 그 전이를 고름
- 버그 경로 강조: 차트의 상태와 전이를 빨갛게, 마지막 상태는 칠함. 버그 경로의 함수를 지도에 칠하는 단추
- 기존 파일에는 걸이만 둠. `store.ts`(View에 `chart`), `actions.ts`(`setView` 끝의 `viewHooks`), `graph.ts`(`applyHighlight` 끝의 `mapHooks`), `panels.tsx`(함수 상세에 한 줄), `main.tsx`(시작 한 줄), `schema.ts`(타입). 모두 24줄 더하고 1줄 바꿈
- `crates/atlas-wasm`의 `meta()`에 `statechart`를 더함(뷰어가 데이터를 받는 곳)

#### 고정 사례 (`fixtures/statechart-strata/`)

- `atlas-data.json`: strata 목업의 기준 스냅샷 사본(커밋과 `since`가 있는 테스트를 뺌)에 함수 `repair_range`와 엣지 하나를 더하고 상태 차트를 넣음. `fixtures/strata/`는 그대로
- `statechart/`: 손으로 쓴 `SPEC.tla`(객체 수명, 리더와 팔로워), `graph.dot`(TLC 형식, 지문 id), `report.md`(TLC 오류 경로, NoResurrection 위반), `trace.json`, 읽지 않는 `chart.mmd`와 `view.mjs`
- 일부러 넣은 경우: 구현 함수가 없는 action(Crash), 어느 커맨드에서도 닿지 않는 함수의 action(Repair, `repair_range`), SCIP 심볼로 적은 함수, 함수와 테스트를 섞은 규칙, 시작 상태로 되돌아가는 전이(Crash, Purge)와 앞 상태로 돌아가는 전이(Repair)
- `expected.json`: 설계 표에서 손으로 옮긴 정답(차트, 보고, 검사 결과)
- `golden/`: 다른 사례처럼 `cargo run -p atlas-engine --example golden`으로 만듦. `golden.mjs`가 모든 사례를 돌기 때문

### 확인

- `scripts/check.sh` PASS(fmt, clippy `-D warnings`, 시험 116개, 뷰어 dist 다시 빌드 비교, `golden.mjs --check`). 부하 4.5
- 새 시험: atlas-model 4개(형식 왕복, 묶은 형식, 차트 없는 데이터 그대로), atlas-extract 10개(명세, DOT, 라벨, 문제 코드, 심볼, 버그 경로, 파일 없음), atlas-engine 2개, atlas-cli 2개(`--data`로 고정 사례와 바이트 단위로 같음, 문제 있을 때 종료 2와 파일 그대로)와 기존 `--append` 시험에 상태 차트가 남는지 확인을 더함
- 새 탭 화면 확인(headless Chromium 1440x900, 스크립트 `<scratch>/w10-4/probe-chart.js`). 탭 순서, 상태 6과 시작 상태 하나, 전이 이름 8, Put을 누르면 PUT 커맨드 지도에서 `put_object`, `engine_put`, `wal_append`에 표시, 함수 상세의 전이를 누르면 차트로 돌아가 같은 전이 선택, Repair를 누르면 전체 저장소 지도에서 `repair_range`, Crash는 차트에 남음, 버그 경로 강조로 전이 4개와 상태 5개, 지도에서 함수 8개, 지우기 단추, 상태를 누르면 드나드는 전이 3개. 콘솔 로그 0, 외부 요청 0
- 같은 페이지를 기존 비교 스크립트(`probe7.js`)로도 돌려 항목 205개, 콘솔 로그 0
- 밝은 화면, 어두운 화면, 폭 420px 스크린숏을 눈으로 봄. 이름표 겹침을 보고 자리 찾기를 더함
- 잠금 파일: `Cargo.lock`, `viewer/package-lock.json`은 바뀌지 않음. 새 의존성 없음

### 측정

| 항목 | 값 | 부하 |
|---|---|---|
| `build --data --statechart`(release, 고정 사례) | 0.00초(`/usr/bin/time` 해상도 밑), 최대 메모리 7.4~7.7MB, 3번 | 7.3 |
| 상태 차트 탭 열기(그래프 지도에서 누르고 두 프레임) | 17~39ms, 10번 | 3.7 |
| 전이 Put을 눌러 커맨드 지도까지(두 프레임) | 33~50ms, 10번 | 3.7 |
| 전이 Repair를 눌러 전체 저장소 지도까지(두 프레임) | 38~76ms, 10번 | 3.7 |
| 고정 사례 pack HTML | 1,033KB(데이터 원본 53KB, 넣은 크기 15KB) | |
| `viewer/dist/atlas.wasm` | 1,605,978바이트에서 1,642,109바이트(+36,131). 상태 차트 레코드의 serde 코드 | |
| `viewer/dist/app.js` | 116,576바이트에서 148,638바이트(+32,062) | |

### 정답 파일 변화

- 기존 네 사례의 `golden/`: 바뀐 것 없음
- 새 사례 `fixtures/statechart-strata/golden/` 3개(snapshots, diffs, search). 커밋이 없어 비교는 0, 검색은 기본 질문 4개
- `fixtures/validate/cases.json`: 사례 15개 추가만(3,357줄 더함, 지운 줄 0)

### 남은 것

- 진짜 TLC가 만든 graph.dot과 report.md로는 돌려 보지 않음. 이 VM에 TLA+ 도구가 없어 형식은 TLC 문서의 형식대로 손으로 씀
- 실제 저장소(감시 대상 넷)에 상태 차트를 붙여 보지 않음. 그 저장소들의 명세가 없음
- 터미널 앱(`repo-atlas tui`)과 데스크톱 앱에서는 상태 차트를 보이지 않음. 데스크톱은 같은 웹 화면이라 탭이 생길 것이지만 WebKitGTK에서 돌려 보지 않음
- 전이가 같은 두 상태 사이에 둘 이상이면(action이 다른 평행 전이) 선이 겹침. 고정 사례에는 없음
- 상태가 수백 개인 차트의 그리기 시간은 재지 않음
- 상태 차트 탭의 화면 비교 항목은 `probe7.js`에 넣지 않고 따로 둔 스크립트로만 확인함

### 범위 밖에서 고친 파일

- `crates/atlas-wasm/src/lib.rs`: `meta()`에 `statechart` 한 줄(뷰어가 받게)
- `crates/atlas-engine/src/lib.rs`, `crates/atlas-engine/src/statechart.rs`, `crates/atlas-engine/tests/statechart.rs`: 보고 계산(기존 계산은 그대로)
- `crates/atlas-extract/src/lib.rs`: `pub mod statechart;`와 데이터를 만드는 곳의 `statechart: None`
- `scripts/make-validate-cases.mjs`, `fixtures/validate/cases.json`: 새 검사 코드의 사례(코드마다 사례가 있어야 하는 시험 때문)
- `crates/atlas-model/tests/golden_validate.rs`: 상태 차트 사례로도 읽기 성질 시험
- `viewer/src/app/actions.ts`, `graph.ts`, `main.tsx`, `panels.tsx`, `store.ts`, `viewer/src/schema.ts`: 걸이(10-1도 고치는 파일)
- `README.md`: 명령 한 줄과 고정 사례 표 한 줄

## 10-5 큰 저장소의 진입점 결과

계획: 10-3이 찾은 뒷일(uv의 `bin:uv`가 함수 1개에만 닿고 clap derive 서브커맨드가 커맨드로 나오지 않음). 작업 폴더는 worktree `agent-a9393c7742e8b4582`(시작 커밋 `ededee4`). 코드와 BUILD-GUIDE는 `a31afca`, 이 문서와 uv 정답 목록은 그다음 커밋에 있다. 측정은 2026-11-26 01:33부터 02:02까지 개발 VM(8코어, 메모리 31GB)에서 했고, 다른 묶음이 같은 VM을 쓰던 때라 잴 때의 부하(`uptime`이나 `/proc/loadavg`의 1분 값)를 함께 적는다.

### 1. 기준 판정

| 기준 | 결과 |
|---|---|
| uv에서 `bin:uv`가 crate 대부분에 닿음, 어느 커맨드에서도 닿지 않는 함수 수 전후 | 맞춤. `bin:uv`가 닿는 함수 1에서 5,590(전체 7,608의 73.5%). 어느 커맨드에서도 닿지 않는 함수 6,312에서 1,904 |
| 최상위와 중첩 clap 서브커맨드가 커맨드로 나옴 | 맞춤. 커맨드 7(실행 파일뿐)에서 85(CLI 78, 실행 파일 7). 인라인 핸들러 5 |
| uv 최상위 서브커맨드의 손으로 쓴 정답 목록과 비교, 놓침 0 또는 예외마다 이유 | 맞춤. 정답 90개(uv 최상위 19, uv 중첩 49, uv-dev 15, 실행 파일 7. 그중 CLI 커맨드 78, 인라인 5)에서 놓침 0, 핸들러 다름 0, 더 찾음 0. 인라인 5개는 아래 4장에 이유 |
| 기존 고정 사례의 정답 파일이 바이트 단위로 같음 | 맞춤. `fixtures/`는 바뀌지 않았고 `check.sh`의 정답 비교 통과. 고정 사례 넷의 pack HTML도 시작 커밋 바이너리와 바이트 단위로 같음 |
| mdBook 추출이 같거나 바뀐 이유를 씀 | 같음. `<scratch>/mdbook`과 `mdbook.scip`으로 만든 데이터와 보고서가 시작 커밋 바이너리의 것과 바이트 단위로 같음 |
| 감시 대상 넷이 `watch/baseline.json` 대비 통과 | 맞춤. 네 대상 모두 "모든 항목이 기준과 같음", 진입점 놓침 0, 종료 0. 기준 수치는 다시 만들지 않음(바뀐 수치 없음). 네 대상의 데이터와 보고서도 시작 커밋 바이너리의 것과 바이트 단위로 같음 |
| `scripts/check.sh` PASS | 맞춤(01:59:51에 끝, 그때 부하 3.16) |
| uv를 주간 감시에 넣지 않음 | 넣지 않음. 정답 목록은 `watch/large/uv-expected.json`에 둠 |

### 2. 바꾼 것

#### 2.1 같은 심볼의 정의가 여러 target에 있을 때 (`crates/atlas-extract/src/lib.rs`)

rust-analyzer는 한 패키지의 target(라이브러리와 실행 파일들)에 있는 같은 경로의 항목에 같은 심볼을 쓴다. uv에서는 `crates/uv/src/lib.rs`의 `main`과 `src/bin/uv.rs`, `uvx.rs`, `uvw.rs`의 `main`이 모두 `rust-analyzer cargo uv 0.0.99 main().`이다. 지금까지는 정의가 여럿이면 참조와 같은 파일의 정의를 골랐고, `src/bin/uv.rs`의 `uv_main(std::env::args_os())`(`use uv::main as uv_main;`)이 자기 자신으로 풀려 엣지가 버려졌다.

- 파일마다 그 코드가 들어가는 target을 정함. target의 루트 파일이면 그 target, 아니면 루트 파일의 모듈 폴더(`src/lib.rs`는 `src/`, `src/bin/uv.rs`는 `src/bin/uv/`) 중 가장 가까운 것. `src/main.rs`와 `src/lib.rs`처럼 두 target이 같은 폴더를 쓰면 정하지 않음(전처럼 고름)
- 후보가 한 패키지의 서로 다른 target에 있을 때만 새 규칙을 씀. 라이브러리 코드는 라이브러리의 정의만, 실행 파일 코드는 자기 target과 라이브러리의 정의만 닿음
- 두 쪽에 다 있으면, 참조 자리의 경로가 라이브러리 이름으로 시작하거나(`uv::main(…)`, `use uv::main as uv_main;`으로 들여온 이름) 자기 target의 후보가 부르는 함수 자신이면 라이브러리 쪽. 그 밖에는 자기 target 쪽
- 남은 후보가 여럿이면 전과 같이 같은 파일, 폴더가 가까운 정의
- 경로와 `use`는 syn으로 읽음(`Syntax::uses`, 참조 줄의 `a::b::` 앞부분)

#### 2.2 clap derive 어댑터 (`adapters.rs`, `syntax.rs`)

uv는 `uv-cli` 패키지에 `Commands`와 그 아래 enum(`PipCommand`, `ToolCommand` 등)을 두고, `uv` 패키지의 `run`에서 `Commands::Pip(PipNamespace { command: PipCommand::Install(args) }) => { … }`처럼 두 단계를 한 패턴으로 나눈다. 프로젝트 커맨드는 `#[command(flatten)] Project(Box<ProjectCommand>)`로 최상위에 펼치고 `run_project`의 `match`에서 나눈다. 지금까지는 같은 패키지의 enum만 찾고, 패턴의 바깥 경로 하나만 보고, 문장 여러 개인 분기는 모두 인라인으로 보냈다.

| 바꾼 것 | 내용 |
|---|---|
| 다른 패키지의 enum | 패턴의 variant 자리 SCIP 심볼(`rust-analyzer cargo uv-cli … Commands#Pip.`)의 패키지에서 enum을 찾음. 심볼이 없으면 전처럼 분기가 있는 패키지 |
| 중첩 패턴 | 패턴 안의 경로를 바깥부터 모두 모음(`Arm::alts`). 튜플 구조체, 구조체 필드, 튜플, 참조, 괄호, `v @ (…)`을 따라 들어감. or 패턴은 갈래마다 따로(`Commands::Cache(… CacheCommand::Clean(args) …) \| Commands::Clean(args)`는 `uv cache clean`과 `uv clean`). 갈래는 패턴 하나에 16개까지 |
| `#[command(flatten)]` | 이름을 더하지 않음. flatten variant만 고르는 분기(`Commands::Project(p) => run_project(…)`)는 커맨드도 인라인도 아님 |
| 묶음 서브커맨드 | 다른 서브커맨드의 앞부분인 이름(`uv pip`)은 커맨드가 아님. 그것만 고르는 분기(`Commands::Pip(PipNamespace { cert, .. }) => cert.as_deref()`)는 옵션을 읽는 코드로 보고 건너뜀 |
| 다시 나누는 `match` | 분기 안에서 바깥 분기가 고른 variant를 다시 나누는 `match`(`run_variant @ (ToolCommand::Uvx(_) \| ToolCommand::Run(_)) => { let (args, …) = match run_variant { ToolCommand::Uvx(args) => …, … } }`)는 새 서브커맨드가 아님 |
| 같은 서브커맨드를 고르는 `match`가 여럿 | `run` 앞부분에 `--isolated` 경고용 `match &*cli.command { Commands::Tool(ToolNamespace { command: ToolCommand::Uvx(_) \| ToolCommand::Run(_) }) => false, … }`가 있음. 서브커맨드를 가장 많이 고르는 `match`(실행하는 `match`)의 분기를 씀 |
| 문장 여러 개인 분기의 핸들러 | 호출인 문장(`f(x)?;`, `Box::pin(g(y)).await`, 마지막 식, `?`, `.await`, `return`, 괄호를 벗겨 함수 호출이나 메서드 호출인 것) 중 저장소 함수를 부르는 마지막 문장에서 처음 나오는 함수. `let` 문장은 인자를 준비하는 것이라 보지 않음. 그런 문장이 없으면 전처럼 인라인. 식 하나나 문장 하나인 분기, 클로저는 전과 같음 |
| `#[derive(Parser)]` enum | clap에서 enum에 Parser를 붙이면 서브커맨드 집합이라 Subcommand와 같이 봄(uv-dev의 `enum Cli`) |
| `#[command(external_subcommand)]` | 이름이 정해지지 않은 외부 명령이라 뺌(uv-cli의 `ExternalCommand::Cmd`) |
| variant 이름 | clap(heck)처럼 대문자가 이어지면 한 낱말(`GenerateJSONSchema`는 `generate-json-schema`, 전에는 `generate-j-s-o-n-schema`). 앞뒤의 `-`는 뗌 |

- 커맨드 이름은 전처럼 실행 파일 이름(`bin_of`), 둘러싼 분기의 이름, 패턴의 이름 차례. `run_project`의 분기는 둘러싼 분기가 없고 flatten이라 `uv run`, `uv sync`로 나옴
- 커맨드 설명은 패턴의 마지막 variant의 문서 주석 첫 문장

#### 2.3 시험

| 시험 | 내용 |
|---|---|
| `crates/atlas-extract/tests/targets.rs` (새로) | 패키지 `app`(라이브러리와 실행 파일)과 `app-cli`(Subcommand enum)의 소스와 SCIP 색인을 시험 안에서 손으로 씀. 실행 파일의 `main`과 라이브러리의 `main`이 같은 심볼. 네임스페이스 구조체, flatten, `v @ (A \| B)`과 다시 나누는 `match`, 옵션을 읽는 `match`, 문장 여러 개인 분기를 담음. 커맨드 6개와 핸들러, 설명, 인라인 0, 실행 파일 `main`에서 라이브러리 `main`으로 가는 엣지, 같은 이름 `helper`가 target마다 제 것으로 풀리는 것을 봄. 시작 커밋의 코드로 돌리면 커맨드가 `bin:app` 하나뿐이라 실패함(확인함) |
| `syntax::tests::nested_patterns_calls_and_uses` (새로) | 중첩과 or 패턴의 경로, 위치, `match_at`, 호출 문장, `use` 이름 |
| `syntax::tests::subcommands_and_exports` | `alts`로 바꾸고 kebab 경우 넷을 더함 |
| `tests::targets_and_paths` (새로) | `module_dir`, `target_of`, `path_at` |

고정 사례(`fixtures/extract-mini`, `extract-svc`)는 고치지 않았다. 고치면 그 정답 파일이 바뀌어 "바이트 단위로 같음" 기준과 맞지 않아, 색인을 시험 안에서 쓰는 쪽을 골랐다.

#### 2.4 문서

- `docs/BUILD-GUIDE.md` 2.1에 target별 심볼 풀기 한 항목, 2.2에 clap derive 규칙 다섯 항목을 더하고 인라인 규칙 한 줄을 고침
- `adapters.rs` 모듈 주석의 clap derive 줄
- `watch/large/uv-expected.json`(새로): uv 정답 목록. 형식은 `watch/expected`와 같아 `watch.mjs`의 `checkEntries`로 맞출 수 있음

### 3. 측정

uv 커밋 `cb44dfa2757f`(10-3과 같음). 저장소와 `CARGO_HOME`은 10-3의 것을 복사해 씀. 툴체인 1.99.1, rust-analyzer 1.99.1(58cf8f9).

| 단계 | 시간 | 최대 메모리 | 부하 | 비고 |
|---|---|---|---|---|
| `rust-analyzer scip`(한 번, `target/` 있음) | 597.8초(9분 57.75초, 그중 "Generating SCIP" 586.0초) | 6.93GB(`/usr/bin/time` 최대 RSS 6,927,728KB) | 2.70에서 4.97 | SCIP 67,147,199바이트. 이 파일로 아래를 모두 돌림 |
| `build --scip` 시작 커밋 바이너리 | 4.36초, 4.19초 | 0.49GB | 0.82, 0.84 | |
| `build --scip` 새 바이너리 | 4.39초, 4.32초 | 0.49GB | 0.84, 0.85 | 같은 입력으로 두 번 돌린 데이터가 바이트 단위로 같음 |
| `pack`(새 데이터) | 0.50초 | 0.13GB | 재지 않음(바로 앞 `build` 때 0.85) | JSON 14,917,290바이트(전 14,896,412)에서 HTML 3,496,520바이트 |
| uv 디버그 빌드(`cargo build --bin uv -j 4`, `--help`를 보려고) | 270.3초 | 2.01GB | 1.74에서 3.82 | 정답 목록용. 데이터 만들기와 상관없음 |
| 감시 넷(`watch.mjs`, 새 바이너리) | 76초(01:53:31에서 01:54:47) | 재지 않음 | 1.60에서 1.86 | 색인 16.2, 28.7, 14.8, 13.1초 |

uv 데이터의 진입점(같은 SCIP, 시작 커밋 바이너리와 새 바이너리):

| 항목 | 전 | 후 |
|---|---|---|
| 함수 | 7,608 | 7,608 |
| 엣지 | 18,269 | 18,270 (실행 파일 `main`에서 `uv::main`으로 하나 더) |
| 커맨드 | 7 | 85 |
| 그중 CLI | 0 | 78 (uv 64, uv-dev 14) |
| 인라인 핸들러 | 0 | 5 |
| `bin:uv`가 닿는 함수 | 1 | 5,590 |
| CLI 커맨드 78개가 닿는 함수(합집합) | 0 | 5,426 |
| 어느 커맨드에서 닿는 함수 | 1,296 | 5,704 |
| 어느 커맨드에서도 닿지 않는 함수 | 6,312 | 1,904 |
| 정답 90개 대비 찾음, 놓침 | 7, 83 | 90, 0 |

- 10-3의 표(함수 7,619, 닿지 않음 6,323)와 함수가 11개 다르다. 10-3은 10-2의 "다른 파일에 둔 `#[cfg(test)] mod x;`" 규칙이 main에 들어오기 전에 쟀고, 그 규칙으로 `uv_keyring::mock`(`crates/uv-keyring/src/lib.rs:128`) 10개와 `uv_lock::lock::windows_emulation_tests::assert_reachability`가 그래프에서 빠진다. 이번 표의 "전"은 시작 커밋 바이너리를 이번 SCIP에 돌린 값
- 남은 1,904개: 이름이 `<타입 as Trait>::메서드`인 trait 구현이 804개(`Display::fmt`, `From::from`, `Deserialize` 등 라이브러리 쪽에서 부르는 것), 들어오는 엣지가 하나도 없는 함수가 1,284개. crate별로 가장 많은 것은 `uv-test` 248(249개 중, 통합 시험만 쓰는 도우미 crate), `uv-distribution-types` 227, `uv-resolver` 164. 하나씩 원인을 가르지는 않음
- `bin:uvx`와 `bin:uvw`가 닿는 함수는 5개씩이다. 두 실행 파일은 같은 폴더의 `uv`를 exec나 자식 프로세스로 띄워서 코드로 이어지지 않음

### 4. uv 정답 목록과 비교

정답 목록은 `uv --help`와 묶음마다 `--help`(이 VM에서 빌드한 uv 0.13.7 디버그, 기본 기능), `crates/uv-cli/src/lib.rs`의 Subcommand enum 열한 개, `crates/uv/src/lib.rs`의 `run`(649줄 `match *cli.command`)과 `run_project`(2255줄)의 분기, `crates/uv/src/commands/mod.rs`의 재내보내기(`pip::compile::pip_compile`이 `uv_pip_commands::compile::pip_compile`), uv-dev의 `enum Cli`, Cargo.toml의 실행 파일을 읽고 손으로 썼다. 분기마다 맡기는 함수를 그 줄에서 읽어 핸들러로 적었다.

| 묶음 | 정답 | 찾음 |
|---|---|---|
| 최상위(`--help`에 보이는 실행 서브커맨드 16, 숨은 것 upgrade, clean, generate-shell-completion) | 19 | 19 |
| auth(login, logout, token, dir, 숨은 helper get) | 5 | 5 |
| tool(run, 숨은 uvx, install, upgrade, list, audit, uninstall, update-shell, dir) | 9 | 9 |
| python(list, install, upgrade, find, pin, dir, uninstall, update-shell) | 8 | 8 |
| pip(compile, sync, install, uninstall, freeze, list, show, tree, check, 숨은 debug) | 10 | 10 |
| workspace, cache, self | 3, 4, 2 | 3, 4, 2 |
| build-backend(숨음) | 8 | 8 |
| uv-dev | 15 | 15 |
| 실행 파일 | 7 | 7 |

- `--help`의 최상위 23개 중 auth, tool, python, pip, workspace, cache, self 일곱은 묶음이라 커맨드가 아니고 아래 단계로 셈
- 인라인 핸들러로 맞춘 다섯(커맨드가 아니고 보고서 `inlineHandlers`의 줄):

| 진입점 | 이유 |
|---|---|
| `uv python find` (lib.rs:1957) | 호출 문장이 없고(`let` 둘과 `show_settings!`), 본문 끝이 `if let Some(Pep723Item::Script(script)) = script { python_find_script(…) } else { python_find(…) }`라 맡기는 함수가 둘. 하나로 정하지 않음 |
| `uv self update` (lib.rs:1475) | `#[cfg(feature = "self-update")]` 분기. self-update는 기본 기능이 아니고 rust-analyzer는 기본 기능으로 색인해 그 안의 `commands::self_update` 호출에 심볼이 없음. 이 빌드에서는 `#[cfg(not(feature = "self-update"))] Commands::Self_(_)` 분기가 오류를 돌려줌 |
| `uv pip debug` (lib.rs:1277, 숨음) | `Err(anyhow!("pip's \`debug\` is unsupported …"))`만 돌려줌 |
| `uv generate-shell-completion` (lib.rs:1510, 숨음) | clap_complete의 `generate`를 부르고 `Ok`. 저장소 함수가 없음 |
| `uv-dev render-benchmarks` (uv-dev lib.rs:103) | `#[cfg(feature = "render")]` 분기. 기본 기능이 아니라 색인에 심볼이 없음 |

- 범위 밖으로 둔 것: clap alias(`uv cache clear`, `uv pip ls`, `uv tool update`, `uv venv`의 `virtualenv`와 `v` 등), `uv run <명령>`의 `ExternalCommand::Cmd`, uvx와 uvw가 uv를 띄우는 프로세스 경계
- 비교는 `watch.mjs`의 `checkEntries`를 그대로 옮긴 스크립트로 했다. 새 바이너리: 정답 90 중 찾음 90, 놓침 0, 핸들러 다름 0, 더 찾음 0. 시작 커밋 바이너리: 찾음 7(실행 파일), 놓침 83

### 5. 정답 파일과 화면 파일

- 바뀐 정답 파일, 화면 비교 항목, 터미널 화면 파일은 없다. `fixtures/`와 `viewer/`는 그대로이고, 고정 사례 넷(strata, synth-small, extract-mini, extract-svc)의 `pack` HTML이 시작 커밋 바이너리의 것과 바이트 단위로 같다. 그래서 화면 비교 probe는 다시 돌리지 않음
- mdBook(`<scratch>/mdbook`, `mdbook.scip`): 데이터와 보고서가 바이트 단위로 같음
- 감시 대상 넷: 기준 수치 그대로 통과. 같은 작업 폴더에서 시작 커밋 바이너리(`--bin`, 다른 `--out`)로도 돌려 네 대상의 데이터와 보고서가 새 바이너리의 것과 바이트 단위로 같음을 봄. `watch/baseline.json`과 `watch/expected/`는 고치지 않음

### 6. 시험하지 못한 것과 남은 것

- uv 데이터로 웹 화면, 터미널, 데스크톱을 다시 재지 않음. 커맨드가 85개로 늘고 커맨드마다 닿는 함수가 수천 개라 10-3의 화면 시간(지도 노드가 가장 많은 커맨드가 함수 1,095개)과 달라질 수 있음
- `uv python find`처럼 `if`로 나뉘어 다른 함수를 부르는 분기는 인라인으로 둠. 갈래마다 커맨드를 두거나 한쪽을 고르는 규칙은 넣지 않음
- 기본 기능이 아닌 `cfg(feature)` 아래 분기(`self update`, `render-benchmarks`)는 rust-analyzer가 분석하지 않아 핸들러를 모름. 기능을 켜고 색인하는 옵션은 없음
- target 판정은 루트 파일과 모듈 폴더로만 함. `#[path]`로 다른 폴더의 파일을 모듈로 쓰거나 `src/main.rs`와 `src/lib.rs`가 같은 폴더를 쓰면 정하지 않고 전 규칙으로 고름. 실행 파일이 `use uv::*;`로 들여온 이름은 라이브러리 이름이 경로에 없어 자기 target 쪽으로 감(uv에는 없음)
- 남은 닿지 않는 함수 1,904개의 원인을 하나씩 가르지 않음. 라이브러리가 부르는 trait 구현과 시험 도우미 crate가 큰 몫이고, 고치려면 2.1의 trait 규칙(외부 trait 구현으로 가는 엣지)을 바꿔야 해 이번 범위 밖
- uv 디버그 빌드는 `--help`를 보려고 한 번만 했고, uv의 다른 기능 조합은 빌드하지 않음

### 7. 이 묶음 밖에서 고친 파일

없음. 고친 파일은 `crates/atlas-extract/src/{adapters.rs, lib.rs, syntax.rs}`, `crates/atlas-extract/tests/targets.rs`(새로), `docs/BUILD-GUIDE.md` 2.1과 2.2, 이 결과 문서, `watch/large/uv-expected.json`. 잠금 파일과 `viewer/dist`는 그대로(새 의존성 없음).

## 남은 것 (모아 둠)

- 클릭 반응: Chromium 56k에서 첫 클릭이 100ms 언저리(82~116ms). 데스크톱(Xvfb, GPU 없음)은 지도 전체를 소프트웨어로 다시 그리는 데 85~128ms가 들어 기준을 못 지킴. 엣지를 층으로 나누거나 canvas로 그려야 함
- 엣지 정확도: 틀리거나 판정에서 뺀 엣지는 모두 제네릭 코드 안에서 너무 넓게 이은 inferred dyn 엣지. 타입 인자를 따라가야 고칠 수 있음. 판정은 에이전트가 코드를 읽어 한 것이고 사람이 다시 보지 않음
- 큰 저장소: 색인(rust-analyzer)이 커밋 하나에 8~10분, 약 7GB. `--jobs`는 uv에서 2 이상으로 돌려 보지 않음. axum, actix-web, tonic을 쓰는 큰 저장소는 아직 재지 않음. uv에서 어느 커맨드에서도 닿지 않는 함수가 1,904개 남음(804개는 라이브러리가 부르는 표준 trait 구현)
- 상태 차트: 실제 TLC 출력과 실제 statechart 산출물로 시험하지 않음. 같은 두 상태 사이 전이 둘은 겹쳐 그려짐. 데스크톱과 터미널에서 확인하지 않음
- 터미널 `timing` example이 스냅샷 하나뿐인 데이터를 다루지 못함
