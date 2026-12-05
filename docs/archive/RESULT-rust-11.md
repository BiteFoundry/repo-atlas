# Rust 전환 11단계 결과: 데스크톱 클릭, 엣지 정확도, 두 번째 큰 저장소, 검색, 터미널과 상태 차트

계획: `docs/PLAN-rust-11.md`. 측정은 2026-11-26, 이 저장소의 개발 VM(8코어, 31GB)에서 함.

## 진행

- 다섯 묶음을 하위 에이전트 다섯이 각자 git worktree에서 나란히 진행함(47분~2시간 57분). 끝난 차례대로 11-5, 11-4, 11-2, 11-1, 11-3을 main에 옮김(cherry-pick). 손으로 푼 충돌은 없음
- 합친 뒤 고친 것 둘. 11-3의 새 시험(`crates/atlas-extract/tests/wrappers.rs`)이 11-2가 색인 구조체에 더한 항목을 몰라 컴파일되지 않아 채움. 터미널이 비교를 바꿀 때마다 11-4의 BM25 색인을 미리 만들어 56k에서 `[`가 300ms쯤 느려져, 그 단계를 빼고 바꾼 뒤 첫 검색이 만들게 함
- 11-2의 열린 질문(제네릭 함수의 타입 인자를 저장소 안 호출로만 정함)은 사용자가 지금 규칙을 그대로 두기로 정함
- 아래 11-1~11-5 절은 각 에이전트가 쓴 결과이고, 시간은 다른 에이전트가 빌드하거나 색인하던 중에 잰 것이 많음. 합친 뒤 다른 일이 없을 때 다시 잰 값을 먼저 둠

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 11-1 데스크톱 클릭 반응 | 56k와 uv에서 첫 클릭을 포함한 클릭이 데스크톱과 Chromium 모두 100ms 이내, 첫 화면 1.5초 유지, 화면 비교 그대로 | 일부 지킴. 큰 지도(노드 250개 또는 엣지 800개 넘음)를 canvas로 그림. Chromium은 모든 클릭 15~50ms, 데스크톱 전체 저장소 지도는 16~43ms. 데스크톱 커맨드 지도는 클릭 사이를 띄우면 48번 중 47번이 100ms 안(최대 105ms)이지만, 쉬지 않고 누르면 첫 클릭이 107~128ms. 화면 비교 그대로 |
| 11-2 엣지 정확도와 닿지 않는 함수 | 새 표본에서 판정에서 뺀 것을 틀린 것으로 세도 95% 이상, uv의 닿지 않는 함수를 원인별로 | 지킴. 제네릭 코드의 dyn 엣지를 실제로 넘기는 타입 인자로 좁히고, `?`에서 저장소 안 `From` 구현으로 inferred 엣지를 이음. 새 씨앗의 무작위 60개가 모두 맞음. uv의 닿지 않는 함수 1,904개에서 1,889개, 원인별 표 있음 |
| 11-3 두 번째 큰 저장소와 색인 시간 | actix-web, axum, tonic을 쓰는 20만 줄 이상 저장소에서 모든 단계, 진입점 누락 0, `--jobs` 비교, 색인 시간 실험 | 지킴. qdrant(Rust 59만 줄, actix-web와 tonic)에서 모든 단계가 돎. 정답 224개 대비 놓침 0. `--jobs 2`가 커밋 셋 히스토리를 1,372초에서 934초로 줄이고 출력은 바이트 단위로 같음(메모리 최대 16.05GB). 데이터를 그대로 두고 색인을 빠르게 하는 설정은 없었음 |
| 11-4 검색 | 임시 질문 세트에서 지금 검색보다 낮지 않음, 56k 검색 50ms 이내, 바뀐 정답 파일 이유 | 거의 지킴. BM25와 문서 주석(`doc` 선택 항목)과 그래프 순위 보정. 임시 질문 52개에서 상위 1개 35에서 37, 상위 5개 44에서 46. 56k 검색은 색인이 다 된 뒤 최대 19ms. 다만 첫 화면 뒤 약 1초 동안은 색인을 만드는 중이라 242~380ms |
| 11-5 터미널과 상태 차트 다듬기 | 스냅샷 하나인 데이터에서 `timing`, uv 터미널 시간, 겹치는 전이, 데스크톱과 터미널에서 상태 차트 | 지킴. uv에서 열기 150~210ms, 키 109번 가운데 값 3.0~6.1ms. 같은 두 상태 사이 전이가 40px 넘게 떨어져 그려짐. 터미널 `s` 키에 상태 차트 보기. 데스크톱에서 전이를 누르면 지도에 표시됨 |

## 합친 뒤 다시 잰 값 (부하 평균 0.9~2.4)

| 항목 | 10단계 끝 | 11단계 |
|---|---|---|
| Chromium, 56k 커맨드 목록(페이지가 `#catalog button.cmd`를 만들 때까지, 6번) | 1,257~1,499ms | 1,225~1,423ms |
| Chromium, 56k 지도 클릭(`scripts/click-probe.js`, gap, 2번씩 12클릭) | 첫 클릭 82~116ms, 그 뒤 30~54ms | 커맨드 지도 17~38ms(첫 클릭 32, 35), 전체 저장소 지도 15~17ms |
| Chromium, uv 지도 클릭(같은 방식) | 첫 클릭 45~65ms, 그 뒤 30~46ms | 커맨드 지도 15~31ms, 전체 저장소 지도 16~17ms |
| 데스크톱, 56k 커맨드 지도 클릭(gap, 2번) | 91~224ms(10-1) | 58~98ms(첫 클릭 89, 82) |
| 데스크톱, uv 커맨드 지도 클릭(gap, 2번) | 재지 않음 | 55~105ms(첫 클릭 74, 85. 100 넘음 1번) |
| 데스크톱, 커맨드 지도 클릭(nowait, 56k와 uv 2번씩) | | 56k 64~108ms(첫 클릭 108, 107. 100 넘음은 이 둘), uv 62~128ms(첫 클릭 128, 108. 100 넘음 5번) |
| 데스크톱, 전체 저장소 지도 클릭(56k와 uv, 두 방식) | | 18~39ms |
| 터미널, 56k `[` 가운데 값(`timing` example, 5판) | 786~865ms(9-4, 부하 2~5) | 782ms(합친 뒤 고친 판, 부하 0.9~1.5). 고치기 전 1,115ms |
| 터미널, 56k 키 109번 | | 가운데 값 5.0ms, 최대 33.6ms |

- 페이지는 합친 main의 실행 파일로 패킹함. 56k는 `synth3.json`, uv는 같은 uv SCIP을 합친 main으로 다시 추출한 데이터
- gap은 지도가 뜬 뒤 1.5초를 쉬고 클릭 사이에 400ms를 둠. nowait은 쉬지 않음(`scripts/click-probe.js` 끝의 인자)
- 콘솔 로그는 모든 Chromium 측정에서 0

## 합치면서 한 것

- 각 묶음의 결과 문서(`docs/result-11/11-N.md`)를 아래 절로 옮기고 `docs/result-11/`은 지움. 11-1의 클릭 측정 스크립트는 `scripts/click-probe.js`로 옮김
- `crates/atlas-extract/tests/wrappers.rs`: 11-2가 더한 `Info.sig`, `Document.local_occ`, `local_info`를 채움
- 터미널(`crates/atlas-tui/src/app.rs`의 `compute_until`): 비교를 바꿀 때마다 검색 색인을 미리 만들던 단계를 뺌. 11-4 뒤 이 단계가 56k에서 216~299ms(11-4 전 58~61ms)라 `[`가 1,115ms가 됐음. 빼고 나니 782ms. 대신 비교를 바꾼 뒤 첫 검색이 색인을 만듦(56k에서 위 단계 시간만큼). 처음 열 때는 그대로 미리 만듦. 계산 단계가 다섯에서 넷이 되어 `newer_request_stops_older` 시험과 `timing` example의 단계 이름을 고침
- 11-2와 11-3이 같은 추출기를 고쳤으므로 합친 바이너리로 다시 확인함(아래)

### 확인

- `scripts/check.sh` PASS(모두 합치고 고친 main), `scripts/check-desktop.sh` PASS
- 웹 화면: 고정 사례 다섯을 합친 main으로 패킹해 화면 비교 항목 1,060개(strata 234, synth-small 230, extract-mini 171, extract-svc 220, statechart-strata 205). 10단계 기준과 다른 것은 11-4가 이유를 쓴 18개(검색 결과와 설명, extract-mini 함수 상세의 문서 주석)뿐. 11단계 기준으로 `base11-*.json`을 새로 둠. 콘솔 로그 0
- 실제 저장소 감시: 네 저장소 모두 11-2가 다시 만든 `watch/baseline.json`과 같음(종료 0), 진입점 누락 0
- uv(같은 SCIP, 합친 바이너리): 정답 90개 중 찾음 90, 놓침 0. 닿지 않는 함수 1,889개로 11-2의 값과 같음
- qdrant(11-3의 SCIP, 합친 바이너리): 정답 224개 중 찾음 224, 놓침 0, 핸들러 다름 0, 더 찾음 0. 11-2의 좁히기가 함께 들어가 11-3이 잰 데이터보다 dyn 엣지가 9,206개에서 7,932개, call 엣지가 25,970개에서 26,000개(`?`에서 `From`으로)가 됨. 함수 16,192개와 커맨드 218개는 같음. 이 엣지를 따로 표본 판정하지는 않음
- 뷰어 wasm: 비운 대상 폴더에서 `check.sh`가 `viewer/dist`를 다시 만들어 커밋된 것과 같음
- 잠금 파일: 루트 146개, desktop 416개, npm 110개 모두 2026-11-11 이전 판. 새 고정 사례 `fixtures/extract-generic`은 외부 crate가 없음
- 한국어 문서: `slop_scan.py --info` WARN 0

## 11-1 데스크톱 클릭 반응 결과

계획: `docs/PLAN-rust-11.md`의 11-1. 측정은 2026-11-26, 개발 VM(8코어)에서 함. 다른 에이전트 넷이 같은 VM에서 빌드와 측정을 하던 때라 부하 평균이 2.1~4.7이었고, 표마다 잰 때의 부하를 적음.

### 요약

| 기준 | 결과 |
|---|---|
| 56k와 uv에서 첫 클릭을 포함한 클릭이 headless Chromium에서 100ms 이내(커맨드 지도와 전체 저장소 지도, 각 10번 이상) | 지킴. 새 판 클릭 192번이 모두 15~50ms. 첫 클릭 17~49ms |
| 같은 기준을 데스크톱(WebKitGTK, Xvfb)에서 | 못 지킴. 전체 저장소 지도는 클릭 192번이 모두 16~43ms로 지킴. 커맨드 지도는 그 뒤 클릭 중앙값이 69~81ms(옛 판 90~131ms)로 줄었지만, 첫 클릭이 77~134ms이고 그 뒤 클릭 176번 중 10번이 100ms를 넘음(가장 느린 것 135ms) |
| 옛 판(main)과 새 판을 같은 부하에서 번갈아 잼, uv도 잼 | 함. 아래 표 |
| Chromium 첫 화면(56k 커맨드 목록) 1.5초 | 대체로 지킴. 새 판 10번 중 9번이 1,209~1,450ms, 1번이 1,525ms(부하 4.39, 같은 때 옛 판 1,176ms). 옛 판은 1,176~1,433ms |
| 고정 사례 넷의 화면 비교 855개와 정답 파일 그대로, 콘솔 오류 없음 | 지킴. 바뀐 정답 파일과 화면 비교 항목 없음. statechart-strata 205개도 그대로 |
| canvas 지도에서 선택, 설명 풍선, 끌어 옮기기, 휠 확대, 미니맵, 배지, 키보드 포커스 | Chromium에서 하나씩 확인함. 데스크톱에서는 클릭만 확인함 |

### 바꾼 것

- 큰 지도를 canvas에 그림(`viewer/src/app/mapcanvas.ts` 새로). 노드가 250개를 넘거나 엣지가 800개를 넘는 지도가 대상이다. 56k의 커맨드 지도(노드 441, 엣지 2,445)와 전체 저장소 지도(노드 43, 엣지 1,680), uv의 커맨드 지도(노드 421, 엣지 972)와 전체 저장소 지도(노드 89, 엣지 877)가 여기에 든다. 고정 사례의 지도는 가장 큰 것이 노드 167개라서 모두 SVG 그대로다
- canvas 지도에서도 SVG는 남긴다. 노드 `<g>`는 지금과 같은 마크업(제목, `tabindex`, `data-id`)으로 두고 상자만 투명하게 그려서 누르기, 키보드 포커스, 노드 설명 풍선, 상태 차트의 지도 표시(클래스)를 그대로 받는다. 영역과 엣지는 SVG에 그리지 않는다. 엣지 설명 풍선은 포인터 근처 엣지를 격자로 찾아 SVG의 `<title>`에 넣는다
- 색과 굵기, 글꼴은 CSS에서 읽는다. 숨긴 SVG(`#gprobe`)에 같은 클래스를 주고 `getComputedStyle`로 읽어 클래스 조합마다 기억한다. 테마가 바뀌면 다시 읽는다
- 한 번 그린 지도를 두 층으로 둔다. 영역과 엣지를 바탕 모양(선택이 없으면 그대로, 있으면 흐림)으로 그린 층과 노드를 그린 층이다. 클릭하면 두 층을 붙이고, 모양이 바뀐 엣지와 노드만 위에 다시 그린다. 같은 모양의 선은 Path2D 하나로 묶어 한 번에 긋는다
- canvas는 `willReadFrequently`로 만들어 CPU에서 그리게 한다. 아래 "원인"을 볼 것
- 배지 글자 폭을 기억한다(`graph.ts`의 `tw`). WebKit에서는 canvas 글꼴을 정하는 데 시간이 들어, 클릭마다 배지 수십 개의 폭을 재는 데 32ms까지 걸렸다
- 함수 상세의 "이 함수에 닿는 커맨드" 목록은 패널 높이를 넘는 줄을 클릭이 1초 멈춘 뒤에 그린다(`panels.tsx`, 이미 있던 `progressive`의 넷째 인자). 전에는 다음 프레임에 그려서 연속 클릭에서 다음 클릭의 처리 시간을 가져갔다
- README의 화면 코드 문단에 canvas 지도 한 줄을 더함

### 원인 (옛 판)

- 데스크톱 WebKitGTK 2.52는 Xvfb에서 Skia GPU 경로를 Mesa llvmpipe(소프트웨어 OpenGL, 8코어 모두)로 돌린다. 그리기 호출 하나의 값이 비싸다. 시험에서 곡선 300개를 하나씩 그으면 한 경로로 그을 때보다 40~130ms 더 걸렸고, 둥근 사각형도 같았다. GPU 쪽 canvas도 비싸서 CPU canvas로 바꾸니 크게 줄었다
- 옛 판은 오른쪽 패널(HTML)이 바뀌면 지도 SVG도 함께 다시 그려져 90~176ms가 들었다. canvas로 바꾼 뒤 같은 다시 그리기가 31~57ms였다
- Chromium의 옛 판은 첫 클릭에 SVG 요소 약 4,100개의 스타일 계산(65ms)과 배치(20ms), 그 뒤 클릭에 엣지 경로 2,445개의 hit test(38ms)가 들었다

### 확인한 방법

- `bash scripts/check.sh`: PASS(fmt, clippy, 테스트, 뷰어 다시 빌드 비교, `golden.mjs --check`). `viewer/dist`는 `scripts/build-viewer.sh`로 다시 만듦
- 화면 비교(10단계의 `probe7.js`와 같은 스크립트, headless Chromium 1440x900): strata 234, synth-small 230, extract-mini 171, extract-svc 220, statechart-strata 205개 모두 다른 것 0, 콘솔 로그 0. 앞의 넷은 10단계 기준 파일과, statechart-strata는 main의 뷰어로 만든 페이지와 견줌
- 문턱을 0으로 바꿔 모든 지도를 canvas로 그린 시험 빌드로도 다섯 사례의 화면 비교 항목이 모두 같았다(항목은 DOM과 글자를 보므로, 그림은 아래 화면 대조로 봄)
- 화면 대조: 같은 시험 빌드와 main을 같은 조작 뒤 찍어 픽셀을 견줌(strata, 밝은 테마 둘과 어두운 테마 하나). 크게 다른 픽셀(차이 60 넘음)은 556~2,019개이고, 확대해 보니 거의 노드 글자의 앤티에일리어싱이다(SVG는 서브픽셀, canvas는 회색조). 처음 대조에서 찾은 차이 둘을 고쳤다. 강조된 엣지 끝의 화살촉 색(템플릿이 `.ge.up + .ah`로 칠함)과 흐린 노드 위 비교 표시의 글자다. 상태 차트의 버그 경로 표시(노드 8개)도 두 판이 같게 보였다
- 실제 문턱 빌드에서 SVG로 남는 지도는 main과 픽셀이 같거나(strata 하나, synth-small 둘은 0개) 거의 같다(strata 둘은 4개와 738개, 차이 값 11과 2)
- canvas 지도의 조작(Chromium, 56k 커맨드 지도): CDP 마우스 클릭으로 선택(함수 상세가 열림), 끌기로 이동(+100, +80), 휠로 확대, 미니맵 클릭으로 이동, 그때마다 canvas가 다시 그려짐, 엣지 위에서 설명 풍선 글자, 노드 제목 441개, 배지, Tab으로 노드에 포커스가 가고 Enter로 선택됨. 콘솔 오류 0

### 측정 방법

- 페이지: 같은 실행 파일(`target/release/repo-atlas pack <데이터> --out <html> --template <템플릿>`)로 패킹함. 옛 판은 main(b5c6d4c)의 `viewer/template.html`과 `viewer/dist`를 꺼내 썼다. 56k는 10단계와 같은 합성 데이터, uv는 10-5가 만든 `uv-new.json`
- 클릭 스크립트: `scripts/click-probe.js`. 커맨드 목록이 뜨기를 기다려 지도 탭을 열고, 지도에 고르게 흩어진 함수 노드 12개를 누른 뒤, 전체 저장소 지도로 바꿔 노드 12개를 누른다. 클릭 하나는 노드 가운데에 pointerdown과 pointerup을 보내고 requestAnimationFrame 두 번까지의 시간이다. `gap`은 지도가 뜬 뒤 1.5초를 쉬고 클릭 사이에 400ms를 둔다. `nowait`은 쉬지 않는다. 맨 끝 인자 둘(`'gap', 12`)을 바꿔 씀
- 데스크톱: main의 `desktop/`을 `cargo build --release --locked --manifest-path desktop/Cargo.toml`로 빌드하고 아래처럼 돌림. 결과 JSON의 `result.cmd`가 커맨드 지도, `result.all`이 전체 저장소 지도의 클릭 시간이다

```
NO_AT_BRIDGE=1 REPO_ATLAS_PROBE=scripts/click-probe.js REPO_ATLAS_PROBE_OUT=out.json \
  xvfb-run -a -s "-screen 0 1920x1200x24" dbus-run-session -- desktop/target/release/repo-atlas-desktop page.html
```

- Chromium: 10단계와 같은 CDP 클라이언트(headless, 1440x900)로 페이지를 열고 같은 스크립트를 돌림. 첫 화면은 페이지 맨 앞에 넣은 스크립트가 `#catalog button.cmd`가 생기는 때를 잼
- 한 판(라운드)마다 56k와 uv, `nowait`와 `gap`에 대해 Chromium 새 판, 데스크톱 새 판, Chromium 옛 판, 데스크톱 옛 판 차례로 돌리고, 다음 판에서는 옛 판을 먼저 둠. 두 판을 돌렸고, 데스크톱 새 판은 따로 2번을 더 잼(옛 판과 번갈아 돌리지 않은 시험의 대조군)

### 측정값

클릭 시간(ms). 첫 클릭은 지도가 뜬 뒤 첫 번째, 그 뒤는 나머지 11번씩을 모은 것이다.

| 환경, 데이터, 방식 | 판 | 횟수 | 부하 | 커맨드 지도 첫 클릭 | 커맨드 지도 그 뒤(중앙값), 100ms 넘음 | 전체 저장소 지도 |
|---|---|---|---|---|---|---|
| 데스크톱 56k nowait | 새 | 4 | 2.2~4.5 | 101, 121, 134, 104 | 65~98(81), 0/44 | 28~41 |
| | 옛 | 2 | 2.4~3.6 | 198, 153 | 97~162(131), 20/22 | 29~215(두 번 모두 처음 두 클릭이 127~215) |
| 데스크톱 56k gap | 새 | 4 | 2.5~3.4 | 84, 98, 87, 95 | 50~107(69), 3/44 | 16~34 |
| | 옛 | 2 | 2.3~3.9 | 114, 188 | 91~137(108), 16/22 | 19~34 |
| 데스크톱 uv nowait | 새 | 4 | 2.4~4.2 | 110, 121, 94, 106 | 63~135(81), 3/44 | 30~43 |
| | 옛 | 2 | 3.9~4.0 | 157, 158 | 81~132(97), 10/22 | 29~41 |
| 데스크톱 uv gap | 새 | 4 | 2.9~4.1 | 83, 85, 102, 77 | 56~110(74), 4/44 | 17~34 |
| | 옛 | 2 | 3.4~4.5 | 139, 152 | 73~134(90), 4/22 | 19~34 |
| Chromium 56k nowait | 새 | 2 | 2.2~4.5 | 49, 49 | 31~50(33), 0 | 33~34 |
| | 옛 | 2 | 2.4~3.6 | 64, 39 | 32~67(34), 0 | 20~34 |
| Chromium 56k gap | 새 | 2 | 2.5~3.8 | 40, 45 | 18~38(25), 0 | 15~17 |
| | 옛 | 2 | 2.1~4.7 | 38, 39 | 26~57(34), 0 | 12~17 |
| Chromium uv nowait | 새 | 2 | 3.8~4.2 | 34, 32 | 29~37(33), 0 | 32~34 |
| | 옛 | 2 | 3.8~3.9 | 42, 39 | 31~50(33), 0 | 33~34 |
| Chromium uv gap | 새 | 2 | 3.1~3.8 | 19, 17 | 15~40(18), 0 | 16~17 |
| | 옛 | 2 | 4.0~4.1 | 35, 36 | 19~43(25), 0 | 4~17 |

- Chromium의 nowait 값이 33ms 근처에 모이는 것은 클릭이 이전 프레임 처리와 겹쳐 두 프레임(60Hz) 뒤에 끝나기 때문이다
- 데스크톱의 같은 클릭 24번을 쉬지 않고 이어 누르는 시험(부하 약 2.3): 새 판 58~89ms, 옛 판 133~225ms. 부하 약 3.9에서 다시 재니 새 판 60~126ms(대부분 60~93ms), 옛 판 110~366ms. 그동안 llvmpipe 스레드가 쓴 CPU 시간은 새 판 7.65초, 옛 판 15.1초
- 데스크톱 새 판의 가벼운 클릭을 나눠 잼(부하 약 3.75, uv gap): 클릭 처리 JS가 9~32ms(함수 상세 3~12ms, 강조와 canvas 그리기 5~20ms)이고, 나머지 40~70ms는 그 뒤 WebKit의 배치와 그리기, 합성이다
- Chromium 첫 화면(56k, 번갈아 6번, 부하 4.07~4.39): 새 판 1,525, 1,300, 1,358, 1,368, 1,209, 1,307ms. 옛 판 1,176, 1,232, 1,376, 1,382, 1,213, 1,433ms. 위 클릭 측정의 첫 화면은 새 판 1,437, 1,450, 1,273, 1,289ms
- 데스크톱의 56k 첫 화면(커맨드 목록까지, 위 클릭 측정): 새 판 1,733~1,821ms와 첫 실행 3,079ms, 옛 판 1,688~1,860ms

### 해 보고 넣지 않은 것

- 첫 클릭(바탕이 흐림으로 바뀜)에 쓸 흐린 층을 지도가 쉬는 동안 미리 그려 둠: 같은 부하에서 번갈아 8번씩 쟀지만 차이가 잡음(±20ms)보다 작아 뺌. 첫 클릭이 느린 까닭은 층 그리기보다 오른쪽 패널이 커맨드 머리글에서 함수 상세로 바뀌는 배치와 그리기로 보인다
- 미니맵의 노드 사각형을 숨기고 잼: 무거운 클릭이 85~97ms에서 84~94ms로, 거의 같아 SVG로 둠

### 남은 것

- 데스크톱 커맨드 지도의 첫 클릭과 일부 클릭이 100ms를 넘는다. 남은 시간은 대부분 JS 밖(WebKit의 배치, 그리기, llvmpipe 합성)이다. 오른쪽 패널이 크게 바뀌는 클릭에서 길다. 패널 그리기를 줄이거나 WebKitGTK의 합성 설정을 바꾸는 것은 이번에 하지 않았다
- 측정은 다른 에이전트의 빌드와 측정이 도는 VM(부하 2.1~4.7)에서 했다. 조용한 VM과 GPU가 있는 데스크톱에서는 재지 않았다
- 데스크톱에서는 끌기, 휠, 미니맵, 설명 풍선, 키보드를 손으로 확인하지 않았다(클릭 스크립트만 돌림)
- canvas 지도의 그림 차이: 글자 앤티에일리어싱이 SVG와 다르다. 흐린 엣지가 겹친 곳이 더 진해지지 않는다(같은 모양의 선을 한 경로로 그음). 강조된 엣지는 흐린 엣지 위에, 위쪽 경로가 맨 위에 그려진다
- 지도가 떠 있는 동안 llvmpipe가 쓰는 CPU는 재지 않았다

## 11-2 엣지 정확도와 닿지 않는 함수 결과

계획: `docs/PLAN-rust-11.md`의 11-2. 작업은 git worktree `.claude/worktrees/agent-ac8ed080c397a23f6`에서 함. 측정은 2026-11-26, 이 저장소의 개발 VM에서 다른 에이전트가 빌드하던 중에 함(부하 평균은 측정마다 적음).

### 1. 바꾼 것

#### 일반화 코드의 dyn 엣지 좁히기(`crates/atlas-extract/src/generic.rs`)

- 10단계의 dyn 규칙은 trait 선언으로 남은 호출을 그 trait의 구현마다 이었음. rust-analyzer는 받는 값이 구체 타입이면 호출을 구현 메서드로 풀기 때문에, 선언으로 남는 호출은 받는 값이 타입 매개변수이거나 trait 객체인 자리뿐임
- 타입 매개변수마다 그 자리에 들어오는 타입의 집합을 셈. 부르는 곳의 받는 값, 인자, turbofish, 경로 앞부분의 타입 인자에서 얻고, 전달용 구현(`impl<T: Tr> Tr for Arc<T>`)은 dyn 자리에서 고른 구현의 self 타입을 받는 값의 타입과 맞춰 얻음. 집합이 바뀌지 않을 때까지 되풀이함
- 값의 타입은 SCIP의 지역 변수와 필드 서명(`signature_documentation`), syn으로 읽은 함수 서명에서 얻음. 그래서 SCIP 지역 심볼의 종류와 서명을 문서마다 따로 담게 함(`index.rs`). syn 쪽은 호출의 받는 값과 인자의 모양, 타입 매개변수 목록, `impl`의 self 타입과 trait, 함수 서명을 모음(`syntax.rs`)
- 좁히기는 엣지를 빼기만 함. 타입을 모르는 경우(trait 객체, 부르는 곳이 안 보이는 매개변수, 저장소 밖 trait의 구현 메서드, 연관 타입, 구조체 리터럴이나 클로저 반환값처럼 타입을 읽지 못한 식, 집합이 24개를 넘을 때)는 전처럼 모든 구현으로 이음. 규칙 전체는 BUILD-GUIDE 2.1
- 닫힌 세계로 봄: 저장소 안의 부르는 곳(시험 코드 포함)만 셈. 라이브러리의 공개 함수를 저장소 밖에서 다른 타입으로 부를 수 있다는 것은 세지 않음. 이 때문에 mdbook의 `with_renderer`, `with_preprocessor`(통합 시험에서만 부름)에서 기본 렌더러와 전처리기로 가던 엣지 7개가 빠짐(5장)
- uv에서 이름이 같은 trait이 여럿이라(`Reporter` 등) 구현을 trait 이름으로 찾으면 맞는 구현이 없다고 보고 엣지를 모두 빼는 일이 있었음. 구현을 trait 이름 자리의 SCIP 심볼로 찾게 고침

#### `?`에서 `From` 구현으로 가는 엣지(`crates/atlas-extract/src/convert.rs`)

- uv의 닿지 않는 함수 중 저장소 안 `impl From<E0> for E`의 `from`이 126개였음. `f(x)?`가 부르는 `From::from`은 SCIP에 참조가 없음
- `?` 바로 앞이 workspace 함수 호출이고, 그 함수가 `-> Result<_, E0>`, `?`가 든 함수가 `-> Result<_, E>`로 선언됐으며, E0과 E와 구현의 두 타입이 인덱스의 같은 심볼이면 call 엣지를 잇고 `conf: "inferred"`를 붙임. 클로저와 `async` 블록 안의 `?`는 그 블록의 결과로 돌아가므로 셈하지 않음
- 이름으로 맞추지 않음. uv에는 `Error`라는 타입이 crate마다 있고, `use uv_resolve_operations::Error as ResolveError` 같은 별칭도 심볼로 같은 타입이 됨
- `.into()`는 세지 않음. `Into`의 포괄 구현을 거치고 저장소 밖 타입의 포괄 구현(`anyhow::Error`)도 많아서, 받는 쪽 타입을 서명만으로 정하기 어려움. `Result` 별칭(`FindPythonResult`), 저장소 밖 함수의 `?`(`reqwest_middleware`), `Err(X)?`도 세지 않음. `Err(X)?`는 uv에서 한 줄로 쓴 것이 2곳뿐이라 넣지 않음

#### 고정 사례와 문서

- `fixtures/extract-generic`: 표준 라이브러리만 쓰는 작은 workspace와 정규화한 색인. `tests/generic.rs`가 일반화 함수, `impl Trait` 인자로 넘긴 호출, 일반화 구조체의 필드, trait 객체, 전달용 구현, `?`와 클로저 안의 `?`를 확인함. `atlas-data.json`이 없어서 `golden.mjs`는 이 폴더를 건너뜀. `cargo run -p atlas-extract --example generic-index`로 다시 만듦
- BUILD-GUIDE 2.1에 두 규칙을 씀. README의 파일 표에 고정 사례 한 줄
- `docs/RESULT-rust-10-edges.md`에 다시 판정한 결과를 7장으로 덧붙임

### 2. 확인한 방법

- 같은 SCIP 색인으로 main의 바이너리(b5c6d4c)와 이 작업의 바이너리를 돌려 데이터를 견줌. 감시 대상 넷과 uv 모두 함수, 커맨드, 테스트는 같고 엣지 순서도 같음. 빠진 엣지는 모두 dyn이고, 더해진 엣지는 uv의 `?` call 엣지 29개뿐
- 빠진 엣지는 코드와 맞춰 봄. tokio-console의 `IdData<T>`, `Arc<T>` 구현(34개), rust-playground의 `Outcome::from_success`(7개), mdbook의 `with_renderer`, `with_preprocessor`(7개), uv의 build-backend 쓰기 함수와 uv-lock의 내보내기 함수(25개)
- uv의 `?` 엣지 29개 중 4개를 코드와 맞춤(`Parser::parse_number`의 `parse_u64(digits)?`, `stream_wheel`의 `self.request(url)?`, `LockTarget::requires_python`의 `find_requires_python(…)?`, `do_lock`의 `uv_resolve_operations::resolve(…).await?`). 모두 맞음
- 새 무작위 표본 60개를 하나씩 판정함(4장). 10단계 표본 109개를 다시 봄(5장)
- `node scripts/watch.mjs --work <작업 폴더> --edge-sample`로 네 대상을 고정 커밋에서 새로 색인해 돌림. 진입점 놓침은 넷 모두 0. 새로 색인한 데이터의 엣지는 위에서 견준 데이터와 같음
- `bash scripts/check.sh` PASS(형식, clippy, 테스트, 뷰어 dist 비교, `golden.mjs --check`)
- 닿지 않는 함수의 원인은 작업 폴더의 스크립트(`classify.mjs`)로 나눔. SCIP의 모든 참조(정의, 참조, 둘레 심볼)를 뽑는 작은 도구(`refdump`)의 결과와 데이터를 같이 읽음. 이 둘은 커밋하지 않음

### 3. 측정

#### 엣지

같은 색인에서 main(b5c6d4c)과 이 작업의 바이너리로 만든 값.

| 대상 | 엣지 | dyn | call | inferred 엣지 | inferred 비율 | 닿지 않는 함수 |
|---|---|---|---|---|---|---|
| mdbook | 542 → 535 | 39 → 32 | 501 → 501 | 40 → 33 | 7.38% → 6.17% | 54 → 54 |
| rust-playground | 161 → 154 | 28 → 21 | 131 → 131 | 28 → 21 | 17.39% → 13.64% | 55 → 55 |
| tokio-console | 775 → 741 | 86 → 52 | 685 → 685 | 88 → 54 | 11.35% → 7.29% | 365 → 365 |
| rustypaste | 97 → 97 | 0 → 0 | 82 → 82 | 0 → 0 | 0% → 0% | 2 → 2 |
| uv | 18270 → 18274 | 1127 → 1102 | 17087 → 17116 | 1127 → 1131 | 6.17% → 6.19% | 1904 → 1889 |

- 닿지 않는 함수는 커맨드 어디에서도 닿지 않는 그래프 함수
- 감시 대상 넷에서 닿지 않는 함수 수는 그대로. 빠진 엣지가 이어 주던 함수에는 다른 길도 있었음. tokio-console에서 들어오는 엣지가 없는 함수가 3개 늘었음(`<Task as Unsent>::is_unsent`, Resource, AsyncOp의 같은 메서드). 원래도 커맨드에서 닿지 않았고, 시험에서 닿던 길(`IdData::drop_closed`의 과대 dyn 엣지)이 없어짐
- uv의 inferred 엣지는 dyn이 25개 줄고 `?` call 엣지가 29개 늘어 4개 늚

#### uv 추출 시간

`repo-atlas build . --scip <uv.scip>`(10-5에서 만든 색인), 같은 색인으로 두 바이너리를 번갈아 다섯 번씩 돌림. 부하 평균 4.61~10.25(다른 에이전트의 빌드가 돎).

| 바이너리 | 추출(초), 돌린 차례대로 | 가운데 값 | 최대 메모리 |
|---|---|---|---|
| main(b5c6d4c) | 8.5, 6.6, 4.7, 6.7, 6.3 | 6.6초 | 약 490MB |
| 11-2 | 14.2, 5.6, 5.4, 10.5, 6.8 | 6.8초 | 약 519MB |

- 부하가 흔들려 시간 차이는 이 측정으로 가를 수 없음. 메모리는 다섯 번 모두 약 29MB 늚. 지역 심볼의 서명을 따로 담는 것이 이유로 보이지만 나눠 재지는 않음

#### 감시(watch.mjs, 새로 색인)

부하 평균 6.00(시작 때). 색인 시간 mdbook 41.5초, rust-playground 65.9초, tokio-console 24.3초, rustypaste 26.4초. 추출은 넷 모두 0.3초 이하.

| 대상 | 진입점 정답 | 찾음 | 놓침 |
|---|---|---|---|
| mdbook | 14 | 14 | 0 |
| rust-playground | 22 | 22 | 0 |
| tokio-console | 11 | 11 | 0 |
| rustypaste | 9 | 9 | 0 |

### 4. 새 무작위 표본(seed 20261126)

#### 고른 방법

- 이 작업의 바이너리로 만든 네 대상의 데이터(엣지 1527개)를 대상 순서(targets.json)와 데이터 순서대로 한 줄로 놓고, mulberry32(seed 20261126)로 Fisher-Yates 섞기를 한 뒤 앞 60개. `scripts/watch.mjs`의 무작위 표본과 같은 방법이고 seed만 다름. 층화 표본은 뽑지 않음
- 판정 기준은 `docs/RESULT-rust-10-edges.md` 2장과 같음. 조건 라벨은 엣지 하나에 첫 자리의 조건을 붙이는 규칙(모든 자리에 조건이 있을 때만)에 맞는지도 봄

#### 결과

| 표본 | 엣지 | 맞음 | 건너뜀 | 틀림 | 맞음 / 전체(건너뜀을 틀림으로 셈) |
|---|---|---|---|---|---|
| 새 무작위 N | 60 | 60 | 0 | 0 | 100% |

- 대상별: tokio-console 32, mdbook 14, rust-playground 11, rustypaste 3
- 종류별: call 54, dyn 4(모두 inferred), spawn 2
- 1527개 중 dyn이 105개(6.9%)라 무작위 60개에 dyn은 4개만 들어옴. dyn만의 정확도를 말하기에는 적음. 10단계 표본 중 남은 dyn 엣지의 판정은 5장

| # | 대상 | 종류 | 엣지 | 자리 | 판정 | 근거 |
|---|---|---|---|---|---|---|
| N1 | tokio-console | call | `state::FieldValue::truncate_registry_path` → `state::truncate_registry_path` | tokio-console/src/state/mod.rs:445 | 맞음 | `FieldValue::Debug(truncate_registry_path(s))`. 조건 라벨도 그 match arm |
| N2 | tokio-console | call | `stats::<AsyncOpStats as Unsent>::take_unsent` → `stats::<ResourceStats as Unsent>::take_unsent` | console-subscriber/src/stats.rs:373 | 맞음 | `self.stats.take_unsent()`. AsyncOpStats의 `stats` 필드가 ResourceStats |
| N3 | tokio-console | dyn | `view::View::render` → `view::resource::<ResourceView as HelpText>::render_help_content` | tokio-console/src/view/mod.rs:252 | 맞음 | `help_text.render_help_content(…)`, `&dyn HelpText`. 자원 화면이면 ResourceView. 조건 `if self.show_help_modal` |
| N4 | rust-playground | spawn | `request_database::<EndGuardInner as Drop>::drop` → `request_database::Handle::attempt_end_request` | src/request_database.rs:256 | 맞음 | `h.spawn(async move { handle.attempt_end_request(id, how).await })`, `if let Some(handle) = handle.take()` 안 |
| N5 | tokio-console | call | `view::View::render` → `view::table::TableListState<T, N>::render` | tokio-console/src/view/mod.rs:228 | 맞음 | `self.tasks_list.render(…)`. 같은 함수를 ResourcesList arm에서도 부르고, 엣지 하나에 첫 자리의 조건을 붙이는 규칙(lib.rs, 자리마다 조건이 있을 때)대로 TasksList arm |
| N6 | rust-playground | call | `metrics::track_metric_no_request_async` → `metrics::record_metric_complete` | src/metrics.rs:258 | 맞음 | `record_metric_complete(labels, elapsed)` |
| N7 | tokio-console | dyn | `stats::<Arc<T> as Unsent>::is_unsent` → `stats::<TaskStats as Unsent>::is_unsent` | console-subscriber/src/stats.rs:607 | 맞음 | `impl Unsent for Arc<T>`의 `T::is_unsent(self)`. `IdData<Arc<TaskStats>>`(aggregator)에서 T가 TaskStats |
| N8 | mdbook | call | `html::serialize::serialize_end` → `html::tree::Element::name` | crates/mdbook-html/src/html/serialize.rs:102 | 맞음 | `el.name()` |
| N9 | rust-playground | call | `server_axum::cache_versions_task` → `server_axum::cache::cache_task` | src/server_axum.rs:720 | 맞음 | `cache_task(rx, move \|\| {…})` |
| N10 | tokio-console | call | `stats::ResourceStats::drop_resource` → `sync::std_impl::Mutex<T>::lock` | console-subscriber/src/stats.rs:439 | 맞음 | `self.dropped_at.lock()`. 필드 타입이 `crate::sync::Mutex` |
| N11 | tokio-console | call | `stats::TaskStats::poll_duration_histogram` → `sync::std_impl::Mutex<T>::lock` | console-subscriber/src/stats.rs:249 | 맞음 | `self.poll_stats.timestamps.lock()` |
| N12 | rustypaste | call | `server::upload` → `header::ContentDisposition::get_file_name` | src/server.rs:431 | 맞음 | `content.get_file_name()?`, content는 ContentDisposition. 조건도 그 match arm |
| N13 | tokio-console | call | `Server::serve_with` → `Server::into_parts` | console-subscriber/src/lib.rs:947 | 맞음 | `} = self.into_parts();` |
| N14 | rust-playground | call | `server_axum::api_orchestrator_integration_impls::<ExecuteRequest as TryFrom<api::EvaluateRequest>>::try_from` → `server_axum::api_orchestrator_integration_impls::parse_edition` | src/server_axum.rs:1037 | 맞음 | `parse_edition(&edition)?`, `if edition.trim().is_empty()`의 else 쪽 |
| N15 | tokio-console | call | `warnings::<LostWaker as Warn<Task>>::check` → `state::tasks::Task::is_completed` | tokio-console/src/warnings.rs:185 | 맞음 | `!task.is_completed()` |
| N16 | rust-playground | call | `server_axum::serve` → `server_axum::static_file_service` | src/server_axum.rs:82 | 맞음 | `static_file_service(config.root_path(), …)` |
| N17 | mdbook | call | `mdbook::determine_renderers` → `builtin_renderers::CmdRenderer::new` | crates/mdbook-driver/src/mdbook.rs:414 | 맞음 | `Box::new(CmdRenderer::new(key.clone(), command))`, `else if key == "markdown"`의 else 쪽 |
| N18 | tokio-console | call | `aggregator::shrink::Shrink::try_shrink_map` → `aggregator::shrink::Shrink::should_shrink` | console-subscriber/src/aggregator/shrink.rs:157 | 맞음 | `self.should_shrink::<(K, V)>(…)` |
| N19 | tokio-console | call | `view::tasks::<TasksTable as TableList<12>>::render` → `view::Width::new` | tokio-console/src/view/tasks.rs:77 | 맞음 | `view::Width::new(Self::WIDTHS[0] as u16)` |
| N20 | mdbook | call | `html::tree::MarkdownTreeBuilder<'opts, 'event, EventIter>::update_code_blocks` → `html::tree::Element::insert_attr` | crates/mdbook-html/src/html/tree.rs:1026 | 맞음 | `code_el.insert_attr("class", …)` |
| N21 | tokio-console | call | `ConsoleLayer::send_stats` → `aggregator::Flush::trigger` | console-subscriber/src/lib.rs:471 | 맞음 | `self.shared.flush.trigger()`, `if capacity <= self.flush_under_capacity` 안 |
| N22 | mdbook | call | `html_handlebars::hbs_renderer::<HtmlHandlebars as Renderer>::render` → `utils::fs::write` | crates/mdbook-html/src/html_handlebars/hbs_renderer.rs:421 | 맞음 | `fs::write(destination.join("toc.html"), …)`, mdbook_core의 `utils::fs` |
| N23 | rust-playground | call | `server_axum::serve` → `Config::github_token` | src/server_axum.rs:115 | 맞음 | `.layer(Extension(config.github_token()))`. 미들웨어 인자 안에서 부른 함수는 call |
| N24 | tokio-console | call | `view::resources::<ResourcesTable as TableList<9>>::render` → `state::resources::Resource::target` | tokio-console/src/view/resources.rs:113 | 맞음 | `resource.target()` |
| N25 | mdbook | call | `load::load_book_from_disk` → `load::load_summary_item` | crates/mdbook-driver/src/load.rs:73 | 맞음 | `load_summary_item(summary_item, src_dir, Vec::new())?` |
| N26 | rust-playground | call | `server_axum::serve` → `Config::request_database` | src/server_axum.rs:79 | 맞음 | `config.request_database()` |
| N27 | mdbook | call | `SummaryParser<'a>::parse_numbered` → `SummaryParser<'a>::next_event` | crates/mdbook-summary/src/lib.rs:413 | 맞음 | `self.next_event()` |
| N28 | tokio-console | call | `aggregator::shrink::<ShrinkVec<T> as Default>::default` → `aggregator::shrink::ShrinkVec<T>::new` | console-subscriber/src/aggregator/shrink.rs:137 | 맞음 | `Self::new()` |
| N29 | tokio-console | call | `state::resources::ResourcesState::update_resources` → `state::resources::kind_from_proto` | tokio-console/src/state/resources.rs:195 | 맞음 | `kind_from_proto(resource.kind?, strings)` |
| N30 | mdbook | dyn | `cmd::command_prelude::CommandExt::arg_open` → `cmd::command_prelude::<Command as CommandExt>::_arg` | src/cmd/command_prelude.rs:38 | 맞음 | `self._arg(arg!(…))`. CommandExt의 기본 메서드, 구현은 Command 하나 |
| N31 | mdbook | call | `builtin_preprocessors::links::LinkType<'a>::relative_path` → `builtin_preprocessors::links::return_relative_path` | crates/mdbook-driver/src/builtin_preprocessors/links.rs:220 | 맞음 | `LinkType::Include(p, _) => Some(return_relative_path(base, &p))`. 조건도 그 arm |
| N32 | rust-playground | dyn | `server_axum::with_coordinator` → `metrics::<coordinator::ClippyRequest as HasLabelsCore>::labels_core` | src/server_axum.rs:452 | 맞음 | `req.labels_core()`, clippy 핸들러가 ClippyRequest로 with_coordinator를 부름 |
| N33 | rustypaste | call | `paste::Paste::store_file` → `util::get_dir_size` | src/paste.rs:155 | 맞음 | `util::get_dir_size(&upload_dir)`, `if let Some(max_dir_size) = …` 안 |
| N34 | tokio-console | call | `Server::serve` → `Server::serve_with` | console-subscriber/src/lib.rs:926 | 맞음 | `self.serve_with(tonic::transport::Server::default())` |
| N35 | tokio-console | call | `warnings::<LostWaker as Warn<Task>>::check` → `state::tasks::Task::waker_count` | tokio-console/src/warnings.rs:186 | 맞음 | `task.waker_count() == 0` |
| N36 | tokio-console | call | `ConsoleLayer::record` → `record::Recorder::record` | console-subscriber/src/lib.rs:479 | 맞음 | `recorder.record(event())`, `if let Some(ref recorder) = self.recorder` 안 |
| N37 | tokio-console | call | `stats::<AsyncOpStats as ToProto>::to_proto` → `attribute::Attributes::values` | console-subscriber/src/stats.rs:392 | 맞음 | `self.stats.attributes.lock().values()`, 필드 타입 `Mutex<attribute::Attributes>` |
| N38 | mdbook | call | `html_handlebars::hbs_renderer::HtmlHandlebars::render_chapter` → `utils::<Path as ToUrlPath>::to_url_path` | crates/mdbook-html/src/html_handlebars/hbs_renderer.rs:116 | 맞음 | `.to_url_path()` |
| N39 | rustypaste | spawn | `setup` → `util::get_orphaned_password_files` | src/main.rs:148 | 맞음 | `thread::spawn(move \|\| loop {…})` 안의 `util::get_orphaned_password_files(…)`, `if cleanup_config.enabled` 안 |
| N40 | mdbook | call | `mdbook::MDBook::preprocess_book` → `mdbook::preprocessor_should_run` | crates/mdbook-driver/src/mdbook.rs:181 | 맞음 | `preprocessor_should_run(&**preprocessor, renderer, &self.config)?` |
| N41 | tokio-console | call | `view::async_ops::<AsyncOpsTable as TableList<9>>::render` → `view::styles::Styles::terminated` | tokio-console/src/view/async_ops.rs:158 | 맞음 | `row.style(styles.terminated())`, `if async_op.dropped()` 안 |
| N42 | tokio-console | call | `view::tasks::<TasksTable as TableList<12>>::render` → `view::controls::Controls::into_widget` | tokio-console/src/view/tasks.rs:273 | 맞음 | `controls.into_widget()` |
| N43 | tokio-console | call | `view::async_ops::<AsyncOpsTable as TableList<9>>::render` → `state::async_ops::AsyncOp::parent_id` | tokio-console/src/view/async_ops.rs:140 | 맞음 | `async_op.parent_id()` |
| N44 | tokio-console | call | `aggregator::Aggregator::publish` → `aggregator::Aggregator::task_update` | console-subscriber/src/aggregator/mod.rs:429 | 맞음 | `self.task_update(Include::UpdatedOnly)` |
| N45 | rust-playground | call | `server_axum::websocket::<coordinator::ExecuteRequest as TryFrom<ExecuteRequest>>::try_from` → `server_axum::api_orchestrator_integration_impls::parse_crate_type` | src/server_axum/websocket.rs:107 | 맞음 | `parse_crate_type(&crate_type)?` |
| N46 | tokio-console | call | `view::table::TableListState<T, N>::scroll_to_first` → `view::table::TableListState<T, N>::scroll_with` | tokio-console/src/view/table.rs:154 | 맞음 | `self.scroll_with(\|_, _\| 0)` |
| N47 | tokio-console | call | `stats::TaskStats::scheduled_duration_histogram` → `stats::Histogram::to_proto` | console-subscriber/src/stats.rs:258 | 맞음 | `.scheduled_histogram.to_proto()`, 필드 타입 Histogram |
| N48 | rust-playground | call | `server_axum::meta_crates` → `server_axum::apply_timestamped_caching` | src/server_axum.rs:494 | 맞음 | `apply_timestamped_caching(value, if_none_match)` |
| N49 | rust-playground | call | `server_axum::serve` → `request_database::Database::spawn` | src/server_axum.rs:80 | 맞음 | `request_db.spawn()`, request_db는 `Config::request_database`가 돌려준 Database |
| N50 | tokio-console | call | `view::task::TaskView::render` → `state::tasks::Task::waker_drops` | tokio-console/src/view/task.rs:204 | 맞음 | `task.waker_drops()` |
| N51 | tokio-console | call | `aggregator::Aggregator::async_op_update` → `aggregator::id_data::IdData<T>::as_proto` | console-subscriber/src/aggregator/mod.rs:363 | 맞음 | `self.async_op_stats.as_proto(include, &self.base_time)` |
| N52 | mdbook | call | `mdbook::determine_preprocessors` → `builtin_preprocessors::cmd::CmdPreprocessor::new` | crates/mdbook-driver/src/mdbook.rs:523 | 맞음 | `Box::new(CmdPreprocessor::new(…))`, `_ =>` arm |
| N53 | mdbook | call | `html::tree::MarkdownTreeBuilder<'opts, 'event, EventIter>::build` → `html::tree::MarkdownTreeBuilder<'opts, 'event, EventIter>::process_events` | crates/mdbook-html/src/html/tree.rs:227 | 맞음 | `builder.process_events()` |
| N54 | tokio-console | call | `intern::Strings::string` → `intern::Strings::insert` | tokio-console/src/intern.rs:41 | 맞음 | `self.insert(string)` |
| N55 | mdbook | call | `html_handlebars::hbs_renderer::<HtmlHandlebars as Renderer>::render` → `html_handlebars::static_files::StaticFiles::add_builtin` | crates/mdbook-html/src/html_handlebars/hbs_renderer.rs:401 | 맞음 | `static_files.add_builtin("toc.js", …)` |
| N56 | tokio-console | call | `stats::TaskStats::drop_task` → `stats::TaskStats::make_dirty` | console-subscriber/src/stats.rs:245 | 맞음 | `self.make_dirty()` |
| N57 | tokio-console | call | `<ConsoleLayer as Layer<S>>::on_event` → `WakeOp::self_wake` | console-subscriber/src/lib.rs:707 | 맞음 | `op = op.self_wake(self_wake)`, `if op.is_wake()` 안 |
| N58 | tokio-console | call | `view::styles::Styles::from_config` → `config::ViewOptions::is_utf8` | tokio-console/src/view/styles.rs:77 | 맞음 | `config.is_utf8()` |
| N59 | mdbook | call | `builtin_preprocessors::links::Link<'a>::from_capture` → `builtin_preprocessors::links::parse_include_path` | crates/mdbook-driver/src/builtin_preprocessors/links.rs:370 | 맞음 | `parse_include_path(rest.as_str())`, `"include"` arm |
| N60 | tokio-console | call | `state::resources::ResourcesState::retain_active` → `state::store::Store<T>::retain` | tokio-console/src/state/resources.rs:267 | 맞음 | `self.resources.retain(\|_, resource\| {…})`, resources는 `Store<Resource>` |

### 5. 10단계 표본 다시 판정

10단계의 무작위 표본 U 50개와 층화 표본 S 59개(seed 20261125)를 이 작업의 데이터에서 다시 봄. 자세한 것은 `docs/RESULT-rust-10-edges.md` 7장.

| 표본 | 엣지 | 남음 | 빠짐 | 남은 것 중 맞음 | 건너뜀 | 틀림 | 맞음 / 남음 |
|---|---|---|---|---|---|---|---|
| 무작위 U | 50 | 46 | 4 | 46 | 0 | 0 | 100% |
| 층화 S | 59 | 57 | 2 | 56 | 1 | 0 | 98.2% |

- 빠진 것: U33, S38, S40(10단계에서 틀림), U5, U16(건너뜀), U22(맞음)
- U22는 `with_preprocessor`에서 LinkPreprocessor로 가는 엣지. 10단계에서는 공개 API라 맞음으로 봤지만 닫힌 세계 규칙으로 빠짐. 맞던 엣지를 하나 잃음
- 남은 S23(건너뜀)은 rust-playground의 `<&T as IsSuccess>`. T가 클로저 반환값의 타입이라 읽지 못함

### 6. uv의 닿지 않는 함수

uv(10-5의 색인, 툴체인 1.99.1)에서 함수 7608개, 커맨드 85개. 커맨드에서 닿지 않는 함수가 1904개에서 1889개가 됨. 그중 시험에서는 닿는 함수가 435개.

#### 나눈 방법

- 들어오는 엣지가 없는 함수(뿌리)는 아래 차례로 처음 맞는 원인에 넣음. 뿌리 아래의 함수(닿지 않는 함수만 거쳐 닿는 함수)는 거쳐 오는 뿌리의 원인이 하나면 그 원인, 여럿이면 "여러 원인 아래"
- 밖의 trait 구현: `impl Display for X`처럼 저장소 밖 trait의 구현 메서드. 표준 라이브러리나 serde가 부르므로 그래프에 엣지가 없음
- 시험 도우미 crate: `crates/uv-test`. `uv`의 Cargo.toml이 기능 우회용으로만 일반 의존성에 두고(주석에 일반 의존성으로 쓰지 않는다고 씀) 시험에서만 씀
- 저장소 trait 구현, 부르는 dyn 자리 없음: 저장소 안 trait의 구현인데 그 메서드를 trait으로 부르는 자리가 없음
- SCIP의 참조로 가름: 시험 코드만, benches나 examples나 build.rs만, 함수 밖(static, const 초기화), `macro_rules` 본문, 그래프 밖 함수만 부름. 참조가 없으면 공개 여부로 나눔
- 속성: `#[serde(with = "…")]` 같은 문자열 이름, derive나 `value_parser`가 부름
- 같은 이름의 해석 안 된 호출: 보고서의 `unresolvedCallSites`에 같은 이름이 있음(cfg로 꺼진 코드 등)

#### 원인별(뿌리 / 뿌리 아래)

| 원인 | main 뿌리 | main 아래 | 11-2 뿌리 | 11-2 아래 |
|---|---|---|---|---|
| 밖의 trait 구현(라이브러리가 부름) | 967 | 276 | 952 | 275 |
| 시험 도우미 crate(uv-test) | 147 | 104 | 147 | 104 |
| 저장소 trait 구현, 부르는 dyn 자리 없음 | 71 | 91 | 72 | 91 |
| 시험 코드만 부름 | 31 | 11 | 31 | 11 |
| 함수 밖(static, const 초기화)에서 참조 | 18 | 10 | 18 | 10 |
| 속성 문자열이 이름으로 부름(serde with 등) | 14 | 1 | 14 | 1 |
| 부르는 곳 없음(pub) | 19 | 20 | 19 | 20 |
| 부르는 곳 없음(비공개) | 4 | 2 | 4 | 2 |
| 같은 이름의 해석 안 된 호출 있음(cfg 꺼진 코드 등) | 4 | 1 | 4 | 1 |
| macro_rules 본문에서 부름 | 3 | 2 | 3 | 2 |
| 속성이 부름(derive, clap value_parser 등) | 2 | 0 | 2 | 0 |
| benches, examples, build.rs만 부름 | 1 | 0 | 1 | 0 |
| 그래프 밖 함수만 부름 | 2 | 0 | 2 | 0 |
| 시험 코드와 benches 등만 부름 | 1 | 0 | 1 | 0 |
| 여러 원인 아래 | 0 | 102 | 0 | 102 |
| 합계 | 1284 | 620 | 1270 | 619 |

- 닿게 된 함수는 16개(뿌리 15, 아래 1)로 모두 `?` 엣지가 닿게 한 From 구현. 새로 닿지 않게 된 함수는 1개(뿌리)로 `<FilesystemWriter as DirectoryWriter>::write_file`. FilesystemWriter는 `write_dist_info(&mut dyn DirectoryWriter)`에만 넘어가고 그 함수는 `write_directory`와 `write_bytes`만 부름. 10단계에서는 일반화 함수 `write_wheel`의 과대 dyn 엣지로 닿았음. 실제로 불리지 않는 함수가 맞게 닿지 않는 쪽으로 감
- 밖의 trait 구현이 가장 많고(뿌리 952), 규칙("함수 이름만 보고 추측한 엣지는 넣지 않는다") 안에서는 이을 수 없음. 표준 trait의 구현은 표준 라이브러리 안에서 불리고 그 호출은 색인에 없음
- 시험 도우미 crate(뿌리 147)는 프로그램 코드가 아니라 그대로 둠
- 닿지 않는 함수가 많은 crate: uv-test 248, uv-distribution-types 227, uv-resolver 164, uv-lock 98, uv-pypi-types 94, uv-pep508 91, uv-configuration 90, uv-auth 65

#### 밖의 trait 구현, trait별(뿌리)

| trait | main | 11-2 |
|---|---|---|
| Display | 283 | 283 |
| From | 126 | 111 |
| Visitor | 91 | 91 |
| Deserialize | 62 | 62 |
| JsonSchema | 45 | 45 |
| Serialize | 40 | 40 |
| Deref | 33 | 33 |
| FromStr | 28 | 28 |
| Debug | 27 | 27 |
| PartialOrd | 26 | 26 |
| PartialEq | 22 | 22 |
| FromIterator | 16 | 16 |
| TryFrom | 15 | 15 |
| IntoIterator | 14 | 14 |
| Hash | 13 | 13 |
| Error | 11 | 11 |

- 남은 From 111개 중 12개를 무작위로 골라 봄. `.into()`로 부름(`MarkerTree`, `SafeUrl` 등), `Result` 별칭(`FindPythonResult`의 `PythonNotFound`), 저장소 밖 함수의 `?`(`reqwest_middleware::Error`), `Err(X)?`(`InvalidPipGroupPathError`)
- 저장소 trait 구현, 부르는 dyn 자리 없음(뿌리 72)의 trait: Hinted 16, Combine 8, Visit 6, Identifier 6, UnnamedRequirementUrl 6, CredentialApi 5, OptionsMetadata 5, Reachable 4, Reporter 3, Cacheable 2

### 7. 정답 파일과 감시 기준 수치

- 고정 사례(`extract-mini`, `extract-svc`, `strata`, `synth-small`, `statechart-strata`)의 데이터와 정답 파일은 그대로. 두 추출 고정 사례의 데이터는 바이트까지 같음(`tests/mini.rs`, `tests/svc.rs`의 정답 데이터 비교 통과). mdBook 진입점 정답(`watch/expected/mdbook.json`)도 그대로
- 새 고정 사례 `fixtures/extract-generic`은 정답 데이터 없이 `tests/generic.rs`의 단언으로 확인함
- `watch/baseline.json`을 다시 만듦(`--reuse --update`). 바뀐 값은 아래와 같고 모두 빠진 dyn 엣지 때문. 네 대상의 `repoAtlas`는 d0d44b1로 바뀜

| 대상 | 키 | 전 | 후 | 이유 |
|---|---|---|---|---|
| mdbook | `edges.dyn`, `inferredEdges` | 39, 40 | 32, 33 | `with_renderer`, `with_preprocessor`의 dyn 엣지 7개가 빠짐(통합 시험의 Spy 타입만 넘어옴) |
| mdbook | `inferredEdgePct` | 7.38 | 6.17 | 위 7개, 33 / 535 |
| rust-playground | `edges.dyn`, `inferredEdges` | 28, 28 | 21, 21 | `Outcome::from_success`의 dyn 엣지 7개가 빠지고 `<&T as IsSuccess>`로 가는 것만 남음 |
| rust-playground | `inferredEdgePct` | 17.39 | 13.64 | 위 7개, 21 / 154 |
| tokio-console | `edges.dyn`, `inferredEdges` | 86, 88 | 52, 54 | console-subscriber `IdData<T>`와 `Arc<T>` 구현의 dyn 엣지 34개가 빠짐. T가 aggregator의 필드 타입으로 정해짐 |
| tokio-console | `condEdges` | 201 | 183 | 빠진 34개 중 18개에 조건 라벨이 있었음 |
| tokio-console | `inferredEdgePct` | 11.35 | 7.29 | 위 34개, 54 / 741 |

### 8. 기준 판정

| 기준 | 결과 |
|---|---|
| 10단계와 다른 seed의 무작위 엣지 50개 이상, 건너뜀을 틀림으로 세도 95% 이상 | 지킴. seed 20261126, 60개 중 60개 맞음(100%) |
| 10단계 표본 다시 판정 | 함. U는 남은 46개 모두 맞음, S는 남은 57개 중 56개 맞음(98.2%). 빠진 6개 중 맞던 엣지 1개(U22) |
| uv의 닿지 않는 함수 표를 원인별로 | 함(6장). 1904개에서 1889개 |
| 고정 사례와 mdBook 정답 파일이 그대로이거나 이유 | 그대로. 새 고정 사례 하나를 더함 |
| 감시 기준 수치를 다시 만들면 바뀐 수치마다 이유 | 7장 |
| 감시 대상 넷 진입점 놓침 0 | 0 |

### 9. 남은 것과 재지 못한 것

- 타입을 읽지 못하는 식: 구조체 리터럴을 받는 값으로 바로 쓴 호출(`Holder { … }.run()`), 클로저 반환값(rust-playground `with_coordinator`의 응답), 연관 타입. 이 자리의 dyn 엣지는 전처럼 넓음. rust-playground의 `<WithOutput<T> as IsSuccess>`에서 `<&T as IsSuccess>`로 가는 엣지가 남은 예
- trait의 기본 메서드 안에서 `self`로 부르는 호출은 Self를 구현 타입마다 나누지 않아 넓게 남음. uv에서는 이것과 `#[derive(CacheKey)]`가 만든 코드 안의 호출, trait 객체 호출이 넓은 dyn 엣지로 남음
- 닫힌 세계 규칙 때문에 라이브러리 공개 API로만 넘어올 수 있는 구현으로 가는 엣지는 빠짐(mdbook 7개). 외부에서 쓰는 라이브러리를 볼 때 이 엣지가 필요하면 공개 함수의 매개변수를 모름으로 두는 선택지를 두어야 함
- `.into()`, `Result` 별칭, 저장소 밖 함수의 `?`로 부르는 From 구현은 아직 닿지 않음(111개)
- uv의 dyn 엣지와 `?` 엣지는 무작위 표본으로 재지 않음. 빠진 dyn 25개와 `?` 엣지 29개 중 4개만 코드와 맞춤
- 추출 시간은 부하 4.6~10.3에서 쟀고 두 바이너리의 차이를 가르지 못함

## 11-3 두 번째 큰 저장소와 색인 시간 결과

계획: `docs/PLAN-rust-11.md`의 11-3. 작업 폴더는 worktree `agent-a2e51b92df2c196ce`(시작 커밋 `b5c6d4c`). 코드, 측정 스크립트, 정답 목록, BUILD-GUIDE와 README는 `f12436d`에, 이 문서는 그다음 커밋에 있다. 공개 Rust 저장소 qdrant를 2026-11-11 커밋에 고정해 받고, 10-3이 uv에서 한 단계를 모두 돌렸다. 측정은 2026-11-26 04:55부터 07:41까지 개발 VM(8코어, 물리 코어 4, 메모리 31GB)에서 했다. 다른 묶음이 같은 VM에서 빌드하던 때라 잴 때의 부하(`/proc/loadavg`나 `uptime`의 1분 값)를 함께 적는다. `<scratch>`는 이 세션의 scratchpad 폴더다.

### 1. 기준 판정

| 기준 | 결과 |
|---|---|
| 새 저장소에서 모든 단계가 끝까지 돌고 단계별 시간, 최대 메모리, 크기, 첫 화면과 클릭 시간을 표로 씀 | 맞춤. qdrant(Rust 593,269줄, actix-web와 tonic)에서 받기, 의존성, `build`, `validate`, `pack`, `--commits`, `--append`, 터미널, 웹 화면, 데스크톱이 모두 끝남(4장). 처음에는 `--commits`가 qdrant의 git hook 때문에 실패해 고침(8.2) |
| 정답 목록 대비 진입점 누락 0이거나 놓친 것마다 이유 | 맞춤. `watch/large/qdrant-expected.json` 224개(HTTP 99, gRPC 101, CLI 5, 인라인 6, 실행 파일 11, TIMER 2)에서 찾음 224, 놓침 0, 핸들러 다름 0, 더 찾음 0. 범위 밖 11개는 목록에 이유. 시작 커밋 바이너리는 찾음 183, 놓침 1, 핸들러 다름 40, 더 찾음 3이었고 어댑터를 고침(5장) |
| `--jobs` 1과 2 이상의 시간과 메모리를 견줌 | 맞춤. 스냅샷 셋에서 `--jobs 1` 1,372.3초 9.49GB, `--jobs 2` 933.6초 16.05GB, 결과는 바이트 단위로 같음(6장) |
| 색인 시간을 줄인 방법과 그것이 바꾸는 데이터 | 다섯 설정과 빈 target을 잼(7장). `--num-threads 8`은 데이터가 같고 시간이 줄지 않음(353.2초와 378.0초). `cfg.setTest: false`는 21% 빠르지만 테스트 3,149개와 함수 78개, 엣지 216개가 빠짐. 빌드 스크립트를 끄면 빌드된 target에서는 2%, 빈 target에서는 33% 빠르지만 함수 153개가 빠지고 7개가 생기며 엣지 737개가 빠지고 134개가 생김. 데이터를 그대로 두고 빨라지는 방법이 없어 `build`는 바꾸지 않음. 나눠 색인하기는 할 수 없는 이유를 씀 |
| 10분이나 16GB를 넘는 단계는 원인을 찾아 줄이거나 이유를 씀 | 9장. 10분을 넘는 것: 빈 target의 `build`(855.3초, 다른 빌드와 겹친 부하 28.6. 부하가 낮을 때 614.5초), 히스토리(스냅샷 셋 1,372.3초, `--jobs 2` 933.6초). 16GB를 넘는 것: `--jobs 2`의 16.05GB(rust-analyzer 둘의 합) |
| 감시 기준 수치 | 다시 만들지 않음. `node scripts/watch.mjs`의 네 저장소가 모두 기준과 같음(43, 41, 44, 40개 항목, 진입점 놓침 0, 종료 0). uv와 mdBook의 데이터와 보고서는 시작 커밋 바이너리와 바이트 단위로 같음 |
| 정답 파일과 화면 비교 항목 | 바뀐 것 없음. `fixtures/`와 `viewer/`를 고치지 않았고 `check.sh`의 정답 비교가 통과. 고정 사례 다섯의 pack HTML이 시작 커밋 바이너리의 것과 바이트 단위로 같음 |
| scratch 12GB 이하, 대상 저장소의 target 지움 | 10장 |

### 2. 대상 고르기

후보 다섯을 2026-11-11 이전의 마지막 커밋(GitHub API의 `until=2026-11-11T23:59:59Z`)으로 `--depth 1` 받아 크기와 빌드에 드는 것을 봤다. 줄 수는 `.rs` 파일 전체(`target/` 밖), 프레임워크와 C 의존성은 `Cargo.lock`과 각 crate의 `Cargo.toml`에서 읽었다.

| 후보 | 커밋 | Rust 줄 | 프레임워크 | 빌드에 드는 것 | 판단 |
|---|---|---|---|---|---|
| qdrant | `09bb4ca` (dev, 2026-11-11) | 593,269 | actix-web(REST), tonic(gRPC), clap(도구). 잠금에 axum도 있지만 qdrant 코드는 쓰지 않음 | prost-build가 `protoc`을 부름. raft-proto가 protobuf-src로 protoc을 C++에서 빌드(autotools, g++). 잠금 패키지 916 | 고름 |
| hyperswitch | `1ffa1d9` (2026-11-11) | 1,118,689 | actix-web(잠금에 axum, tonic도 있음) | libpq(pq-sys), rdkafka-sys, openssl-sys, libgit2-sys. 잠금 패키지 1,058 | uv의 두 배 크기. 재지 않았지만 59만 줄 안팎에서 rust-analyzer가 7~9GB였으니 16GB 가까이 들 수 있어 뺌 |
| kanidm | `253e73a` (2026-11-10) | 233,894 | axum, clap. 잠금에 tonic이 있지만 저장소에 `.proto` 파일이 없음 | libudev-sys, tss-esapi-sys, selinux-sys, clang-sys, PAM 모듈(`pam_kanidm`). 잠금 패키지 804 | 진입점 프레임워크가 axum 하나. libudev-dev와 libpam0g-dev가 이 VM에 없음(dpkg로 확인) |
| meilisearch | `4ef8a91` (2026-11-10) | 272,868 | actix-web, clap | lmdb-master-sys, clang-sys. 잠금 패키지 825 | 후보. 프레임워크가 actix-web 하나이고 줄의 32%(86,452줄)가 `tests/` 아래 |
| lemmy | `dae30ee` (2026-11-10) | 76,998 | actix-web, clap | pq-sys. 잠금 패키지 747 | 20만 줄이 안 됨 |

qdrant를 고른 이유: 20만 줄 기준의 세 배이고 uv(59만 줄)와 크기가 비슷해 견주기 좋다. HTTP(actix-web 속성 라우트 99개)와 gRPC(tonic 서비스 11개, rpc 101개), clap 도구, 실행 파일 11개가 한 저장소에 있다. 생성된 gRPC 코드가 저장소에 커밋되어 있어(`lib/api/src/grpc/qdrant.rs`) 서비스 trait과 서버, 클라이언트를 소스에서 바로 읽을 수 있다. 이 VM에 없는 것은 `protoc` 하나라, qdrant CI(`.github/actions/setup-protoc`)가 쓰는 protoc 34.1(2026-03-19 공개) 공식 zip을 `<scratch>/w11-3/dl/protoc`에 받아 `PROTOC`로 줬다(apt는 쓰지 않음). 후보 다섯의 받은 폴더는 다 본 뒤 지웠다.

### 3. 대상과 데이터

| 항목 | 값 |
|---|---|
| 저장소 | https://github.com/qdrant/qdrant (`dev` 브랜치) |
| 커밋 | `09bb4ca503634d37cd41551eca2e5b5cb44939f7` (2026-11-11, "Release shard holder lock before shard snapshot setup (#11018)") |
| 받는 법 | `git fetch --depth 8`로 그 커밋과 first-parent 7개만. 이 저장소 밖(`<scratch>/w11-3/work/repos/qdrant`)에 받음 |
| Rust | 파일 2,098개, 593,269줄. 가장 긴 파일 18,595줄(생성된 `lib/api/src/grpc/qdrant.rs`) |
| cargo workspace | crate 31개(데이터의 crate 수). 잠금 패키지 916, 받은 의존성 0.6GB, 빌드된 target 2.2GB |
| 진입점 | actix-web REST(`src/actix`), tonic gRPC(`src/tonic`), 실행 파일 열하나(`qdrant`와 도구), clap 도구 둘(`edge-tool`, `edge-shard-query`) |
| 툴체인 | 이 저장소의 1.99.1과 그 rust-analyzer(1.99.1 58cf8f9). qdrant의 `rust-toolchain.toml`은 쓰지 않음(`RUSTUP_TOOLCHAIN`) |
| 더 받은 것 | protoc 34.1 공식 zip(2026-03-19, sha256 `af27ea66…6904`). `<scratch>/w11-3/dl/protoc`에 풀고 `PROTOC`로 줌 |

만든 데이터(새 바이너리):

| 항목 | 스냅샷 하나(`09bb4ca`) | 히스토리(기준 `bab666c` + 커밋 3) |
|---|---|---|
| 함수 | 16,192 | 16,180(기준 스냅샷) |
| 엣지 | 35,393 (call 25,970, dyn 9,206, spawn 167, net 46, chan 4) | 35,378(기준 스냅샷) |
| 커맨드 | 218 (HTTP 99, gRPC 101, CLI 5, 실행 파일 11, TIMER 2) | 218 |
| 인라인 핸들러 | 6 (`edge-shard-query`의 분기) | |
| 테스트 | 3,149 | 3,149 |
| 함수가 있는 파일 | 1,511 | 1,510 |
| 함수 본문 합 | 9.6MB, 가장 긴 함수 1,339줄 | |
| 한 함수에서 나가는 엣지 최대 | 109 | |
| 검사 | 오류 0, 경고 7,436 (요약 없음 7,265, 진입 함수 없는 테스트 170, 닿지 않는 함수 1) | 오류 0, 경고 7,553 (요약 없음 7,382) |
| JSON | 28,602,636바이트 | 28,964,402바이트 |
| pack HTML | 4,794,894바이트 | 4,874,251바이트 |

- 기준 스냅샷(`bab666c`)과 `09bb4ca` 사이에 함수 12개가 더해짐(`Collection::select_shards`, `model_testing`의 edge 검사 함수들 등). 히스토리 표의 함수 수는 기준 스냅샷의 것
- 시작 커밋 바이너리의 데이터와 견주면 커맨드 220에서 218, net 엣지 47에서 46, 함수 수는 같음(5장)

### 4. 측정값

시간은 벽시계 시간이다. 최대 메모리는 그 명령과 자식 프로세스 전부의 RSS 합을 200ms마다 잰 것의 최댓값(`scale-real.mjs`, MiB를 1024로 나눈 GB)이고, 괄호 안은 가장 큰 프로세스 하나다. 부하는 시작할 때 `/proc/loadavg`의 1분 값.

| 단계 | 시간 | 최대 메모리 | 부하 | 비고 |
|---|---|---|---|---|
| 저장소 받기 | 2.6초 | 0.03GB | 12.97 | `--depth 8` |
| 의존성 받기(`cargo fetch --locked`, 빈 `CARGO_HOME`) | 112.4초 | 0.60GB | 12.97 | |
| `build` 처음(`target/` 비어 있음, 시작 커밋 바이너리) | 855.3초 | 8.67GB (rust-analyzer 8.24GB) | 28.63 | 색인 849.4초, 추출 5.3초. 다른 에이전트의 빌드와 겹침 |
| rust-analyzer `scip`만, target 빔 | 614.5초 | 8.22GB | 0.75에서 1.91 | 7.3 |
| rust-analyzer `scip`만, target 있음 | 353.2초, 450.8초, 712.0초 | 8.22GB, 8.57GB, 8.24GB | 0.36, 2.82, 9~15 | 세 SCIP(112,874,546바이트)은 바이트 단위로 같음 |
| `build --scip`(새 바이너리) | 6.8초 | | 2.82 | 추출만. index 단계의 기본 설정 |
| `validate` | 0.3~0.4초 | 0.12GB | 0.93~3.71 | 오류 0 |
| `pack` | 0.9~1.0초 | 0.22GB | 0.93~3.71 | JSON 28.6MB에서 HTML 4.8MB |
| `build --commits HEAD~3..HEAD~1`(스냅샷 3, `--jobs 1`) | 1,372.3초 | 9.49GB (rust-analyzer 8.26GB) | 7.69 | 스냅샷마다 501.2, 423.6, 446.2초 |
| `build --commits` 같은 것, `--jobs 2` | 933.6초 | 16.05GB (하나 8.20GB) | 2.01 | 6장 |
| `build --append`(커밋 1) | 396.9초 | 8.81GB (8.25GB) | 1.93 | 기존 데이터 읽기 0.4초, 색인 388.8초, 추출 6.5초 |
| `validate`, `pack`(히스토리) | 0.4초, 1.0~1.2초 | 0.12GB, 0.22GB | 0.93~1.72 | HTML 4.9MB |
| 터미널(`timing` example, 히스토리) | 3.7초(전부) | 0.15GB | 1.73 | 열기 165ms, 키 가운데 2ms 최대 3.6ms, 구간 바꿈 결과까지 최대 86ms, `[` 가운데 70ms |

웹 화면(headless Chromium, 1440x900, 3번씩). 커맨드 목록은 페이지 시작부터 `#catalog button.cmd`가 생길 때까지. 지도와 클릭은 커맨드(앞에서 40개까지) 중 지도 노드가 가장 많은 것(`POST /collections/aliases`, 닿는 함수 8,005개, 지도 노드 421)에서 쟀다. 클릭은 `pointerup`부터 두 프레임 뒤까지.

| 페이지 | 부하 | 커맨드 목록(218개) | 지도 열기 | 노드 클릭 10번씩 | 전체 저장소 지도 | 그 지도의 클릭 |
|---|---|---|---|---|---|---|
| 스냅샷 하나 | 1.30~1.73 | 396~447ms | 134~155ms | 18~56ms, 가운데 23ms | 34~43ms | 16~32ms |
| 히스토리 | 0.61~1.04 | 464~557ms | 136~151ms | 18~59ms, 가운데 25ms | 34~36ms | 16~28ms |

- 콘솔 오류와 예외는 모두 0. 외부 요청은 이 스크립트가 세지 않음(10-3과 같음)
- 노드 클릭은 모두 100ms 안

데스크톱 앱(Xvfb, WebKitGTK, 프로세스 시작부터 커맨드 목록이 보이고 두 프레임 뒤까지, 히스토리 데이터, 3번, 부하 1.66~1.87). 앱은 이 worktree에서 `cargo build --release --manifest-path desktop/Cargo.toml`로 빌드함(285.7초, 최대 1.41GB).

| 여는 것 | 시간 | 최대 메모리 |
|---|---|---|
| JSON 처음(앱의 페이지 캐시 없음. 읽기, 검사, 패킹 포함) | 1,914~2,544ms. 패킹 끝 627~873ms | 1.02~1.04GB |
| 같은 JSON 두 번째(캐시) | 1,504~1,925ms | 0.73~0.74GB |
| pack HTML | 1,691~1,804ms | 0.70~0.74GB |

uv(10-3, 10-5)와 견줌:

| 항목 | qdrant | uv |
|---|---|---|
| Rust 줄 | 593,269 | 590,146 |
| 함수, 엣지 | 16,192, 35,393 | 7,619, 18,285 (10-3) |
| 커맨드 | 218 | 85 (10-5) |
| 색인(target 있음) | 353~451초(부하 0.4~2.8) | 476~500초 |
| rust-analyzer 최대 | 8.2~8.4GB | 6.8GB |
| JSON, HTML | 28.6MB, 4.8MB | 14.9MB, 3.4MB |

- 줄 수는 같지만 함수가 두 배다. uv는 46%가 `tests/` 아래의 긴 기댓값 문자열이고, qdrant는 라이브러리 코드(`lib/`)가 대부분

### 5. 진입점 정답 목록과 비교

정답 목록은 `watch/large/qdrant-expected.json`(224개)이다. 추출기와 따로, 저장소 코드의 등록을 읽는 작은 스크립트(`<scratch>/w11-3/tools/qexp.mjs`. qdrant 전용이라 커밋하지 않음)로 초안을 만들고, 아래의 특별한 경우는 소스를 하나씩 열어 정했다.

- HTTP 99개: `src/actix/api/*.rs`의 `#[get("…")]` 같은 속성이 붙은 함수 가운데 `config_*_api`나 `src/actix/mod.rs`의 `App::new()`에서 `.service(…)`로 등록한 것. 같은 이름이 두 파일에 있으면(`count_points`는 `count_api`와 `local_shard_api`) `mod.rs`가 들여온 모듈로 정함
- gRPC 101개: `src/tonic/mod.rs`가 `add_service`로 붙인 서버 열하나(공개 서버 여섯, 내부 서버 여섯, `QdrantServer`는 둘 다)마다 proto의 rpc. 핸들러는 그 서버가 받는 타입의 impl 메서드. Points, Snapshots, ShardSnapshots는 `PointsServer::new(PointsTelemetryWrapper::new(points_service))`처럼 래퍼로 감싸 등록하므로 핸들러는 `<PointsTelemetryWrapper<T> as Points>::upsert`이고, 래퍼는 `self.inner.upsert(request)`로 `PointsService`를 부름
- CLI 11개: `edge-tool`의 다섯은 `main.rs`의 `match cli.command`가 `create::run(args)` 같은 함수에 맡김. `edge-shard-query`의 여섯은 `PreparedRequest::build`의 분기가 인자를 요청 값(`ScrollRequest` 등)으로 바꾸는 코드를 그 자리에 씀. 맡기는 함수가 없어 인라인으로 둠
- 실행 파일 11개: `cargo metadata --no-deps`의 bin target. 루트 패키지 `qdrant`의 여섯은 `main`이 같은 심볼이라 핸들러 id에 `@파일`이 붙음
- 주기 작업 2개: src와 lib에서 루프 안의 `sleep(` 37곳을 뽑아 함수 이름과 인자를 보고, spawn하거나 주기처럼 보이는 것은 소스를 열어 봄. `Interval::tick`은 없음. 고정 주기로 도는 것은 `TelemetryReporter::run`(src/main.rs:702에서 spawn)과 `UpdateWorkers::flush_worker_fn`(lib/collection/src/update_handler.rs:255) 둘. 나머지는 재시도, 조건 기다림, 기다리는 시간을 늘리는 루프, 시험 코드
- 범위 밖 11개(목록의 `outOfScope`): staging 기능에서만 컴파일되는 라우트 셋, `/dashboard` 정적 파일 서비스, gRPC 반사 서비스, docopt로 나누는 `wal-ctl`의 명령, uniffi와 pyo3 바인딩, service_debug 기능의 교착 검사 스레드, 바깥 서비스로 가는 reqwest 요청 다섯 등

비교는 `watch.mjs`의 `checkEntries`를 그대로 옮긴 스크립트(`<scratch>/w11-3/tools/cmp.mjs`)로 했다. 같은 SCIP(`qdrant.scip`)에 시작 커밋의 바이너리와 새 바이너리를 돌렸다.

| 항목 | 시작 커밋 바이너리 | 새 바이너리 |
|---|---|---|
| 정답 224개 중 찾음 | 183 | 224 |
| 놓침 | 1 (`edge-shard-query text`의 인라인) | 0 |
| 핸들러 다름 | 40 (Points 30, Snapshots 6, ShardSnapshots 4) | 0 |
| 더 찾음 | 3 (`edge-shard-query text` 커맨드, TIMER 둘) | 0 |
| 커맨드 수 | 220 | 218 |
| 보고서 `rpcs` | 141 | 101 |
| 보고서 `unmatchedRequests` | 13 | 5 |

시작 커밋 바이너리가 어긋난 곳과 고친 것:

| 어긋난 곳 | 원인 | 고친 것 |
|---|---|---|
| gRPC 40개의 핸들러가 `PointsService` 쪽 | 서비스 trait을 구현한 impl을 모두 커맨드로 만들고, 같은 id는 파일 순서로 처음 것(`points_api.rs`가 `telemetry_wrapper.rs`보다 앞)을 남김 | 생성된 서버를 만드는 `XServer::new(…)`, `with_interceptor(…)`의 첫 인자가 이름으로 적은 타입(`syntax::Call::arg_type`)이 그 서비스의 impl 가운데 있으면 그 impl만 씀(`adapters.rs`). 클라이언트 호출의 net 엣지도 고른 impl로만 감(`RemoteShard::recover_shard_snapshot_from_url`에서 `ShardSnapshotsService::recover`로 가던 net 엣지 하나가 빠지고 래퍼로 가는 것만 남음) |
| `edge-shard-query text`가 `QueryRequest::new`를 핸들러로 하는 커맨드 | 분기의 마지막 문장 `Ok(Self::Query(QueryRequest { .., ..QueryRequest::new(args.common.limit) }))`을 호출인 문장으로 보고 그 안의 첫 저장소 함수를 고름 | 대문자로 시작하는 경로를 부르는 식(`Ok(…)`, `Self::Query(…)`)은 인자 안에 호출이 있을 때만 호출인 문장(`syntax.rs`의 `is_call`). `Ok(run(x)?)`는 전처럼 `run` |
| `TIMER ResourceBudget::notify_on_budget_available` | `while !self.has_budget_exact(…) { time::sleep(delay).await; delay = (delay * 2).min(…); }`. 자원이 생길 때까지 기다리는 루프 | `sleep(d)`의 인자가 변수이고 루프 안에서 그 변수에 다시 값을 넣으면 주기 작업으로 보지 않음(`adapters.rs`의 `backoff_sleep`) |
| 인라인 `TIMER src/consensus.rs:135` | 합의 스레드가 실패하면 `thread::sleep(backoff); backoff = cmp::min(backoff * 2, …)`로 기다렸다 다시 시작하는 루프 | 위와 같은 규칙 |
| 보고서의 `gRPC StorageRead.Clone` 8건 | `self.inner.clone().list_files(…)`의 `clone`(생성된 클라이언트의 `Clone` 구현)을 서비스 메서드 호출로 봄 | 생성된 클라이언트의 고유 메서드만 서비스 메서드로 봄. 남은 5건은 바깥 URL로 가는 reqwest 요청(데이터셋, 스냅샷 URL, 오류 보고, 추론, 텔레메트리)이라 맞는 라우트가 없는 것이 맞음 |

- HTTP 99개와 실행 파일 11개, `edge-tool` 다섯은 시작 커밋 바이너리도 모두 맞았다. actix-web 속성 라우트와 `configure`, 모듈이 다른 같은 이름 함수가 바르게 풀림
- 고친 뒤 정답 224개 중 놓침 0, 핸들러 다름 0, 더 찾음 0

### 6. `--jobs` 비교

history 단계와 같은 커밋(`--commits HEAD~3..HEAD~1`, 스냅샷 셋: `bab666c`, `4311bd8`, `ba3ce66`)을 `--jobs 1`과 `--jobs 2`로 만들었다. target 폴더는 qdrant의 것을 함께 씀(10-3). 시작 전 `free -g`의 available은 29GB(`--jobs 2`).

| 항목 | `--jobs 1` | `--jobs 2` |
|---|---|---|
| 시간 | 1,372.3초 | 933.6초 (32% 줄어듦) |
| 스냅샷마다 | `bab666c` 501.2초, `4311bd8` 423.6초, `ba3ce66` 446.2초 | 묶음 1: `bab666c` 478.0초, `4311bd8` 454.1초. 묶음 2: `ba3ce66` 487.0초 |
| 색인 합 | 1,354.1초 | 1,397.1초 |
| 추출 합 | 16.5초 | 21.1초 |
| 프로세스 트리의 최대 RSS | 9,714MB | 16,439MB |
| 가장 큰 프로세스 하나 | 8,455MB (rust-analyzer) | 8,400MB |
| 시작할 때 부하 | 7.69 | 2.01 |
| 결과 | `history.json` | `history-j2.json`. `history.json`과 바이트 단위로 같음 |

- `--jobs 2`는 묶음을 (2, 1)로 나눔. 앞 묶음이 스냅샷 둘을 차례로 색인하는 동안 뒤 묶음이 하나를 색인하므로, 전체 시간은 앞 묶음의 932.1초에 추출을 더한 것. 같은 커밋끼리 견준 스냅샷 하나의 색인 시간은 -5%에서 +9%. 두 실행의 부하가 달라 함께 돌 때 느려지는 정도는 이것으로 나누지 못함
- 메모리는 rust-analyzer 둘이 한꺼번에 떠서 거의 두 배. 16,439MB(16.05GiB)로 16GB를 조금 넘음. 하나는 8.4GB 안팎이라 `--jobs N`의 최대 메모리는 qdrant에서 약 8.4GB의 N배
- `--jobs 1`의 시간에는 다른 에이전트의 빌드가 겹친 부하(시작 7.69, 끝 1.93)가 들어 있어 32%는 부하 차이를 조금 포함함. 같은 부하에서 다시 재지는 않음

### 7. 색인 시간 줄이기

#### 7.1 시간이 어디에 드는가

`build`의 시간은 거의 전부 `rust-analyzer scip`이다(추출 5~7초, 검사 0.3초, 패킹 1초). 부하가 낮을 때(시작 0.36, 도는 동안 1.2 안팎) 기본 설정의 `scip`을 `/usr/bin/time -v`로 재고 rust-analyzer의 CPU 시간을 5초마다 `/proc/<pid>/stat`에서 읽었다(`<scratch>/w11-3/tools/ra.sh`).

| 구간 | 시간 | CPU | 메모리(RSS) |
|---|---|---|---|
| cargo metadata, 빌드 스크립트 결과 읽기, 캐시 채우기 | 처음 35초 | 평균 158%, 최대 370% | 4.7GB까지 |
| SCIP 만들기 | 그 뒤 318초 | 100%(최대 105%) | 4.7GB에서 8.1GB로 |
| 전체 | 353.2초 | | 최대 8,622,672KB |

- 시간의 90%가 한 코어로 도는 구간이다. rust-analyzer 1.99.1의 `scip`은 파일을 한 스레드로 차례로 돌며 SCIP을 쓴다. 이 구간이 짧아지지 않는 한 스냅샷 하나는 이 VM에서 6분 안팎이다
- 부하가 높으면 이 한 스레드 구간이 늘어난다. 같은 SCIP을 만든 기본 설정의 시간은 부하 9~15일 때 712초, 2.8일 때 450.8초, 1.2일 때 353.2초(세 SCIP은 바이트 단위로 같음)

#### 7.2 설정마다 시간과 데이터

`scale-real.mjs --steps index`로 설정마다 `scip`을 돌리고 그 SCIP으로 `build --scip`을 돌려 데이터를 견줬다. target 폴더는 모두 빌드된 상태. 차례로 돌려 시간마다 부하가 달라서, 시간을 견줄 때는 부하를 함께 볼 것.

| 설정 | 시간 | 최대 메모리 | 부하 | SCIP | 함수 | 엣지 | 커맨드 | 테스트 | 기본에만 있는 엣지 | 이것에만 있는 엣지 |
|---|---|---|---|---|---|---|---|---|---|---|
| 기본 | 450.8초 | 8,772MB | 2.82 | 112.9MB | 16,192 | 35,393 | 218 | 3,149 | | |
| `cfg.setTest: false` (no-test) | 354.0초 | 7,817MB | 3.14 | 84.5MB | 16,114 | 35,177 | 218 | 0 | 216 | 0 |
| 빌드 스크립트 끔 (no-build-scripts) | 441.2초 | 7,908MB | 1.89 | 112.2MB | 16,046 | 34,790 | 218 | 3,214 | 737 | 134 |
| 둘 다 | 326.0초 | 6,873MB | 1.47 | 84.6MB | 15,993 | 34,734 | 218 | 63 | 784 | 125 |
| `--num-threads 8` (threads-8) | 380.9초 | 8,763MB | 1.46 | 112.9MB | 16,192 | 35,393 | 218 | 3,149 | 0 | 0 |

부하를 맞춰 다시 잰 것(`ra.sh`, 바로 이어서):

| 설정 | 시간 | 최대 RSS | 부하(시작, 끝) | SCIP |
|---|---|---|---|---|
| 기본 | 353.2초 | 8,622,672KB | 0.36, 1.42 | 처음 만든 `qdrant.scip`과 바이트 단위로 같음 |
| `--num-threads 8` | 378.0초 | 8,628,396KB | 1.42, 1.48 | 같음 |

설정마다 본 것:

- `--num-threads 8`: 데이터가 바이트 단위로 같고 시간도 줄지 않음(353.2초와 378.0초). 첫 35초의 CPU가 최대 600%로 올라갈 뿐 SCIP을 만드는 한 스레드 구간은 그대로. 이 VM의 물리 코어는 4개(기본 스레드 수)
- no-test(`cfg.setTest: false`): 기본보다 21% 빠르고(부하가 비슷한 450.8초와 354.0초) 메모리가 0.9GB 적음. 그러나 테스트가 3,149에서 0이 되고, `#[cfg(test)]` 안의 도움 함수 78개(`Blobstore::as_gridstore`, `LocalShard::append_raw_wal_operation` 등)와 그 엣지 216개가 빠짐. 테스트는 데이터의 일부(바뀐 함수에서 다시 돌릴 테스트)라 쓸 수 없음
- no-build-scripts(`cargo.buildScripts.overrideCommand: ["true"]`): target 폴더가 빌드된 상태에서는 거의 줄지 않음(441.2초, 기본 450.8초). 빌드 스크립트 결과와 proc-macro가 없어 함수 153개가 빠지고 7개가 새로 생기고(빠진 것 중 100개는 `lib/api/src/grpc/qdrant.rs`에서 tonic의 `#[async_trait]`가 펼쳐지지 않은 서비스 trait 메서드), 엣지 737개가 빠지고 134개가 새로 생김(`spawn` 167에서 158). 테스트 수는 proc-macro로 만드는 시험 모듈(`cfg_predicate`의 `tests_mmap`, `tests_mod`)을 다르게 읽어 3,214. 커맨드 218개는 id와 루트가 모두 같음
- 둘 다: 가장 빠르지만(326.0초, 부하 1.47) 위 두 가지 손실을 다 가짐
- `cargo.buildScripts.enable: false`와 `procMacro.enable: false`는 `scip`이 따르지 않음(mdBook에서 SCIP이 바이트 단위로 같았음). 빌드 스크립트는 아무것도 내지 않는 `overrideCommand`로만 끌 수 있음

#### 7.3 빌드되지 않은 checkout

target 폴더가 빈 때(`CARGO_TARGET_DIR`을 빈 폴더로)를 따로 쟀다. rust-analyzer가 먼저 `cargo check`로 빌드 스크립트와 proc-macro를 빌드한다.

| 설정 | 시간 | 최대 RSS | 부하(시작, 끝) | 남은 target |
|---|---|---|---|---|
| 기본, target 빔 | 614.5초 | 8,617,316KB | 0.75, 1.91(빌드 중 14.6까지) | 2.2GB |
| 기본, target 있음(7.1) | 353.2초 | 8,622,672KB | 0.36, 1.42 | |
| 빌드 스크립트 끔, target 빔 | 412.7초 | 8,095,872KB | 1.91, 1.73 | 8KB |

- 빈 target에서는 빌드 스크립트와 proc-macro 빌드에 261초가 더 듦(이 동안 rust-analyzer는 CPU 0%이고 cargo가 모든 코어를 씀). 처음 `build`의 855.3초(부하 28.6)는 이 빌드와 다른 에이전트의 빌드가 겹친 것
- 빌드 스크립트를 끄면 빈 target에서 202초(33%) 빨라지지만 데이터가 7.2의 no-build-scripts와 같은 만큼 바뀜(SCIP 크기가 그것과 같은 112,172,929바이트)
- 빈 target에서 기본 설정으로 만든 SCIP은 target이 있을 때의 `qdrant.scip`과 바이트 단위로 같지 않았다. SCIP 안에 target 경로는 없음(`grep`으로 확인). 그 SCIP을 남기지 않아 어디가 다른지와 데이터가 같은지는 보지 못함

#### 7.4 나눠 색인하기

workspace를 둘 이상으로 나눠 rust-analyzer 여럿으로 색인하는 것은 해 보지 않았다. 할 수 없는 이유:

- `rust-analyzer scip`에 crate나 폴더를 고르는 옵션이 없음. 인자는 경로 하나이고 그 workspace 전체를 색인함
- cargo는 workspace 루트 아래의 path 의존성을 모두 멤버로 넣음. qdrant의 crate 31개는 `lib/` 아래에서 서로 path 의존성이고, `version.workspace = true` 같은 상속을 써서 루트 `Cargo.toml` 없이는 따로 열리지 않음
- `rust-project.json`으로 crate를 고르면 빌드 스크립트의 결과(`OUT_DIR`, cfg)와 proc-macro dylib의 경로를 손으로 만들어 줘야 함
- 나눠도 프로세스마다 의존성 그래프 전체(std와 의존성 crate 916개)를 올리므로, 메모리는 `--jobs`처럼 프로세스 수만큼 늘고 한 스레드 구간은 나눈 크기만큼만 줆

#### 7.5 결론

- 데이터를 그대로 두고 색인 시간을 줄이는 설정은 찾지 못함. 시간의 90%는 rust-analyzer 안의 한 스레드 구간이고, 설정으로 줄어드는 것은 테스트나 빌드 스크립트를 빼서 데이터를 바꾸는 것뿐
- 그래서 `repo-atlas build`의 색인 방법은 바꾸지 않았다. 여러 스냅샷이면 `--jobs`가 시간을 줄이고(6장), 같은 커밋을 다시 돌릴 때는 `--scip`으로 색인을 건너뜀
- 빌드되지 않은 checkout에서는 빌드 스크립트와 proc-macro를 빌드하는 시간이 더 듦(7.3). 이것은 같은 target 폴더를 다시 쓰면 한 번만 듦

### 8. 바꾼 것

#### 8.1 추출기 (`crates/atlas-extract`)

11-2가 같은 crate의 해석과 엣지 부분을 고치므로 어댑터와 그것이 쓰는 문장 판정만 고쳤다. 모두 위 5장의 어긋난 곳을 고친 것이다.

| 파일 | 바꾼 것 |
|---|---|
| `src/adapters.rs` | tonic 서비스 impl 고르기(`XServer::new`, `with_interceptor`의 인자 타입. `TONIC_SERVER_NEW`), 생성된 클라이언트의 고유 메서드만 서비스 호출로 봄, 늘어나는 sleep 루프를 주기 작업에서 뺌(`backoff_sleep`) |
| `src/syntax.rs` | `is_call`: 대문자로 시작하는 경로를 부르는 식은 인자 안에 호출이 있을 때만 호출인 문장(`is_constructor`). 단위 시험 `nested_patterns_calls_and_uses`에 두 분기(`Ok(Self::Q(R { .., ..R::new(1) }))`는 핸들러 없음, `Ok(run(w)?)`는 `run`)를 더함 |
| `src/lib.rs` | 어댑터가 문서의 소스 텍스트를 읽는 `Ctx::text` 하나(다섯 줄) |
| `tests/wrappers.rs` (새로) | 손으로 만든 색인으로 래퍼 impl을 고르는 것, 늘어나는 sleep 루프가 `TIMER`가 되지 않는 것, 고정 주기 루프는 `TIMER`인 것을 봄. 시작 커밋의 `adapters.rs`로는 실패함(`Service`를 고르고 `TIMER svc::wait_ready`가 더 나옴) |

#### 8.2 히스토리 worktree (`crates/atlas-cli/src/build.rs`)

qdrant에서 `build --commits`가 "임시 worktree를 만들지 못함 (/tmp)"으로 12.8초 만에 멈췄다. qdrant의 dev-dependency rusty-hook은 빌드 스크립트에서 `.git/hooks/`에 hook을 깔고(rust-analyzer가 `cargo check`를 돌릴 때), `post-checkout` hook은 `rusty-hook` 실행 파일이 없으면 `cargo install rusty-hook`을 돌린다. 설치는 됐지만 실행 파일이 작업 폴더의 `CARGO_HOME/bin`에 들어가 `PATH`에 없었고, 이어지는 `rusty-hook run`이 찾지 못해 hook이 0이 아닌 값으로 끝났다. `git worktree add`는 post-checkout hook의 종료 코드를 자기 종료 코드로 돌려준다(빈 저장소에 `exit 1` hook을 두고 확인함). hook이 돌린 `cargo install`은 crates.io에서 rusty-hook 0.11.2(qdrant의 `Cargo.lock`에 있는 판)를 받았고, 그 실행 파일은 지웠다. 이 설치가 받은 의존성은 `<scratch>` 안에만 있고 이 저장소의 잠금 파일과는 상관없다.

- repo-atlas가 부르는 git 명령은 모두 `-c core.hooksPath=/dev/null`로 hook을 돌리지 않음. 히스토리 worktree는 사용자의 checkout이 아니고, 대상 저장소의 hook이 우리 쪽 명령을 실패하게 하거나 바깥 명령을 돌리게 둘 이유가 없음
- worktree를 만들지 못하면 오류에 git의 마지막 오류를 붙임(전에는 경로만 보였음)
- `tests/cli.rs`의 `append_gives_the_same_bytes_as_one_full_build`가 시험 저장소에 `exit 1`인 post-checkout hook을 두고 돎

#### 8.3 측정 스크립트와 정답 목록

| 파일 | 바꾼 것 |
|---|---|
| `scripts/scale-real.mjs` | 대상 `qdrant`(`needs: ['protoc']`. `PROTOC`이나 `PATH`에 없으면 시작하지 않음). 단계 `jobs`(`--jobs N`으로 같은 커밋의 히스토리를 만들어 `--jobs 1`과 시간, 메모리, 바이트를 견줌)와 `index`(rust-analyzer 설정마다 `scip`과 `build --scip`, `--index <a,b>`). 둘은 `--steps`로 줄 때만 돎. `watch/large/<대상>-expected.json`이 있으면 진입점을 맞춰 표 아래에 보임. 히스토리 데이터의 함수 수가 "마지막 스냅샷"이 아니라 기준 스냅샷(가장 오래된 커밋)의 것이라 표의 문구를 고침 |
| `watch/large/qdrant-expected.json` (새로) | qdrant 진입점 정답 224개와 범위 밖 11개 |

### 9. 10분이나 16GB를 넘는 단계

| 단계 | 값 | 원인 | 한 것 |
|---|---|---|---|
| 빈 target의 `build` | 855.3초(부하 28.6) | 빌드 스크립트와 proc-macro를 `cargo check`로 빌드하는 시간(부하가 낮을 때 261초)과 rust-analyzer가 한 스레드로 SCIP을 쓰는 시간(318초 안팎). 처음 잰 때는 다른 에이전트 넷의 빌드가 겹쳤음 | 부하가 낮을 때 다시 재니 614.5초로 10분을 조금 넘음. 같은 target을 다시 쓰면 353.2초. 한 스레드 구간은 rust-analyzer 안이라 이 저장소에서 줄이지 못함(7장) |
| `build --commits` 스냅샷 셋 | 1,372.3초 | 스냅샷마다 다시 색인(423~501초씩) | `--jobs 2`로 933.6초. 스냅샷 하나는 10분 안 |
| `--jobs 2`의 메모리 | 16.05GB | rust-analyzer 둘이 동시에 8.2~8.4GB씩 | 이유만 씀. 이 VM(31GB)에서는 `--jobs 3`이 25GB쯤으로 다른 작업과 함께 돌리기 어려움. 메모리가 모자라면 `--jobs 1`(9.49GB) |
| `build --append`(커밋 1) | 396.9초 | | 10분 안 |

- 메모리는 `--jobs 2` 밖에 16GB를 넘는 단계가 없음. 가장 큰 프로세스 하나는 어느 단계든 rust-analyzer의 8.2~8.4GB
- 화면과 터미널, 검사, 패킹은 모두 3초 안

### 10. 확인

- `scripts/check.sh` PASS(07:45:21에 끝, 그때 부하 2.19). `viewer/dist`는 바뀌지 않음
- 단위와 통합 시험: `cargo test -p atlas-extract` 통과(새 `tests/wrappers.rs`, `syntax.rs`의 두 분기), `cargo test -p atlas-cli` 14개 통과(hook 시험을 더한 뒤 `check.sh` 안에서 다시 돎)
- 시작 커밋 바이너리(`b5c6d4c`)와 새 바이너리를 같은 SCIP에 돌림: uv(`w10-5/uv.scip`)와 mdBook(`mdbook.scip`)의 데이터와 보고서는 바이트 단위로 같음. qdrant는 5장의 차이만
- 실제 저장소 감시: `node scripts/watch.mjs --work <scratch>/w11-3/watch/work`(새 바이너리, 05:47부터 05:50까지, 부하 5.6~8.3). 네 저장소 모두 "모든 항목이 기준과 같음", 진입점 놓침 0, 종료 0. `watch/baseline.json`은 다시 만들지 않음
- 고정 사례 다섯(strata, synth-small, extract-mini, extract-svc, statechart-strata)의 pack HTML이 시작 커밋 바이너리와 바이트 단위로 같음. `viewer/`와 `fixtures/`는 고치지 않아 `viewer/dist`는 그대로
- 잠금 파일: `Cargo.lock`, `desktop/Cargo.lock`, `viewer/package-lock.json` 모두 바뀌지 않음(새 의존성 없음)
- 한국어 문서(이 문서, `docs/BUILD-GUIDE.md`, `README.md`) `slop_scan.py --info` WARN 0
- scratch: `<scratch>/w11-3`는 06:53에 6.6GB였고 그 뒤 빈 target 2.2GB를 더해 8.8GB 안팎(따로 잰 두 값의 합)이 가장 컸음. 끝나고 qdrant의 `target/`(2.2GB)와 감시 작업 폴더의 사본을 지움. 남긴 것은 `qdrant.scip`(112,874,546바이트), 데이터(`work/out/qdrant`), 로그, 받은 소스와 의존성. 지운 뒤 3.0GB

### 11. 하지 않은 것과 재지 못한 것

- uv에서 `--jobs 2`는 돌리지 않음(qdrant에서만). qdrant의 `--jobs 3` 이상도 돌리지 않음
- `--jobs 1`과 `--jobs 2`는 부하가 다를 때 쟀음(시작 7.69와 2.01). 같은 부하에서 다시 재지 않음
- 빈 target에서 기본 설정으로 만든 SCIP이 target이 있을 때의 SCIP과 바이트 단위로 달랐는데, 그 파일을 지워 어디가 다른지와 데이터 차이를 보지 못함
- 나눠 색인하기는 해 보지 않음(7.4의 이유)
- 웹 화면의 외부 요청 수는 세지 않음(콘솔 오류와 예외만)
- qdrant를 주간 감시에 넣지 않음. 색인이 6~10분이라 감시의 다른 대상(20~30초)과 맞지 않음
- 히스토리 `--append`는 `--jobs 1`로만 잼(커밋 하나라 `--jobs`가 의미 없음)
- staging 기능, service_debug 기능에서만 컴파일되는 코드는 색인하지 않음(기본 기능만. 정답 목록의 범위 밖)

### 12. 이 묶음의 범위 밖에서 고친 파일

이 묶음의 범위는 `scripts/`, `watch/large/`, `crates/atlas-extract/src/adapters.rs`, `crates/atlas-cli`, 이 문서, BUILD-GUIDE와 README의 이 기능 줄이다. 그 밖에서 고친 것:

- `crates/atlas-extract/src/syntax.rs`: `is_call`에 `is_constructor` 한 규칙과 단위 시험 두 분기. clap 어댑터의 핸들러 고르기가 쓰는 판정이라 어댑터 고침의 일부(5장)
- `crates/atlas-extract/src/lib.rs`: `Ctx::text` 한 함수(어댑터가 sleep 인자를 읽음)
- `crates/atlas-extract/tests/wrappers.rs`(새로): 어댑터 시험

11-2가 고치는 해석과 엣지 부분(`lib.rs`의 해석, `edges`)은 건드리지 않았다.

## 11-4 검색 결과

PLAN-rust-11.md 11-4. 엔진 검색을 키워드 일치에서 BM25F와 순위 보정으로 바꾸고, 추출이 문서 주석을 함수의 선택 항목 `doc`으로 넣는다. 질문 세트는 에이전트가 쓴 임시 세트다.

### 1. 바꾼 것

- 엔진 검색(`crates/atlas-engine/src/search.rs`)
  - BM25F: 필드는 이름(3), 키워드(2), 요약(1), 문서 주석 `doc`(0.7), 경로(함수 id와 파일 경로, 0.5). k1 1.2, b는 요약과 문서 주석 0.75, 나머지 0.5
  - 식별자는 `_`와 CamelCase 경계로 나누고 통째 단어도 넣음. 복수형 `s`만 떼고, 질문 단어는 그 단어로 시작하는 더 긴 색인어와 그 단어의 앞부분인 네 글자 이상 색인어를 절반 가중치로 함께 찾음
  - 순위 보정: 어느 커맨드에서도 닿지 않는 함수는 × 0.75. 상위 12개 후보 안에서 호출 한 단계로 이어진 후보가 있으면 그 점수의 0.2, hub가 아닌 함수를 거쳐 두 단계면 0.1을 더함
  - 점수는 보정한 값 × 100을 반올림한 정수. 로그를 덧셈, 곱셈, 나눗셈으로 직접 계산해 네이티브와 WebAssembly가 같은 값을 냄(정답 파일과 `golden.mjs`가 둘 다 통과)
  - 색인을 나눠 만들 수 있음(`SearchIndex::build_some`, `View::prepare_search`). 정렬한 어휘표 대신 앞 세 글자별 묶음을 써서 나눠 만들 때 마지막에 전체를 정렬하는 일이 없음
- `crates/atlas-engine/src/graph.rs`: 검색이 쓰는 두 함수(`reached_from`, `adjacent`)를 더함. 다른 계산은 그대로
- 데이터 형식: 함수의 선택 항목 `doc`(`crates/atlas-model` schema, validate). 없는 데이터는 전과 같이 읽히고 검사됨. 묶은 형식은 함수 열에 `doc`을 더해 머리글 판을 2로 올림(페이지는 자기 엔진을 담으므로 다른 판을 읽지 않음)
- 추출(`crates/atlas-extract/src/source.rs`, `lib.rs`의 함수 레코드 부분만): rust-analyzer가 주는 문서 주석(`///`, `/** */`, `#[doc]`)에서 첫 문단을 `doc`에 넣음. 첫 문단이 첫 문장(`summary`)과 같으면 넣지 않음. 함수 본문 첫머리의 `//!`는 SCIP에 빠져 있어(작은 crate로 확인) 함수 코드에서 직접 읽음
- wasm: `prepareSearch(key, n)`, 함수 행 끝에 `doc`
- 뷰어: 첫 화면을 그린 뒤 쉬는 시간(`requestIdleCallback`, 없으면 100ms 간격)에 지금 스냅샷의 색인을 1000개씩 만듦. 함수 상세에 요약 다음 문장을 보임(`doc`에서 요약과 겹치는 첫 문장을 뺀 것). 검색 결과는 요약이 없으면 `doc`을 보임. 검색 설명 문구를 지금 하는 일로 바꿈
- 질문 세트 `watch/questions/`(strata 한국어 20, mdBook 영어 32)와 적중률 스크립트 `eval.mjs`
- 문서: DATA-SCHEMA 3장(`doc`), 9장(묶은 형식 판), 10장(검색 순서), BUILD-GUIDE 2.5, README 폴더 표 한 줄

### 2. 한국어 토큰화

- 조사나 어미를 하나 떼고(지금 목록 21개 그대로, `삭제하면` → `삭제`) 남은 말을 두 글자씩 끊음(`디스크` → `디스`, `스크`). 형태소 사전 없이 띄어쓰기와 조사가 달라도 요약과 맞물리게 하려는 것
- 한 글자가 남으면 그대로 둠(`키`, `값`). 다만 조사 한 글자(`WAL은`의 `은`)는 버림
- 질문의 한 단어가 k개 쌍으로 끊기면 그중 절반 이상(올림)이 맞는 함수에만 그 단어 점수를 줌. 두 글자 쌍 하나가 우연히 겹치는 것을 막으려는 것으로, `레이트리밋은 어디야`가 `마이그레이션`의 `레이` 하나로 `migrate` 들을 내놓던 것을 이것으로 없앰
- 영어와 한국어가 붙은 말(`fsync한다`)은 두 단어로 나눔

### 3. 확인한 방법

- `bash scripts/check.sh` PASS(fmt, clippy, 테스트, viewer/dist 비교, `golden.mjs --check`)
- 새 테스트: 토큰화(조사, 두 글자 쌍, snake와 camel, 불용어 정렬, 질문 단어 나누기), 직접 계산한 로그와 표준 로그의 차이, 나눠 만든 색인과 한 번에 만든 색인의 결과가 같음(고정 사례 다섯 전부), 문서 주석 첫 문단, 본문 `//!`
- 묶은 형식 왕복 테스트(`crates/atlas-model/tests/packed.rs`)가 `doc`이 든 extract-mini를 지나감
- `repo-atlas build` 끝까지: 문서 주석 네 형태(`///`, 본문 `//!`, `/** */`, `#[doc]`)를 둔 작은 crate를 rust-analyzer로 색인해 넷 다 `summary`와 `doc`이 나옴을 봄
- mdBook(`cca0f834`)과 uv(10단계 10-5가 만든 `uv.scip`)에서 main 바이너리와 새 바이너리의 보고서(`--report`)가 바이트 단위로 같음. 감시 기준 수치(`watch/baseline.json`)에 드는 값은 바뀌지 않음. 감시(`scripts/watch.mjs`) 자체는 다시 돌리지 않음
- 질문 세트는 검색을 고치기 전에 커밋함(`7567904`). 검색 결과를 본 뒤 질문과 정답은 고치지 않음

### 4. 측정

부하는 잰 때의 `uptime` 1분 평균. 다섯 묶음이 같은 VM에서 돌고 있었다.

#### 4.1 적중률 (임시 질문 세트)

main(`b5c6d4c`)의 viewer/dist와 새 viewer/dist를 `eval.mjs --engine`으로 견줌. mdBook 데이터는 같은 SCIP 색인에서 main 바이너리(옛 데이터, `doc` 없음)와 새 바이너리(`doc` 있음)로 만듦.

| 세트 | 질문 | main 상위 1개 | main 상위 5개 | 새 검색 상위 1개 | 새 검색 상위 5개 |
|---|---|---|---|---|---|
| strata (한국어) | 20 | 17 (85.0%) | 20 (100%) | 17 (85.0%) | 20 (100%) |
| mdBook (영어) | 32 | 18 (56.3%) | 24 (75.0%) | 20 (62.5%) | 26 (81.3%) |
| 합계 | 52 | 35 (67.3%) | 44 (84.6%) | 37 (71.2%) | 46 (88.5%) |

같은 세트로 잰 다른 판:

| 판 | strata 상위 1/5 | mdBook 상위 1/5 | 비고 |
|---|---|---|---|
| 첫 측정(값을 정하고 처음 잰 것) | 17 / 20 | 21 / 26 | 아래 둘을 더하기 전 |
| 최종에서 순위 보정만 끔 | 17 / 20 | 20 / 27 | 닿지 않는 함수 × 1, 이웃 보너스 0 |
| 최종, mdBook 옛 데이터(`doc` 없음) | | 20 / 26 | `doc`이 든 함수가 mdBook에 11개뿐이라 차이 없음 |

- 첫 측정 뒤에 고친 두 가지(앞부분 색인어 찾기, 한국어 단어의 절반 규칙)는 질문 세트가 아니라 고정 사례의 정답 파일을 보고 고친 것(5장의 `compaction은`, `레이트리밋은 어디야`). 그 결과 mdBook의 "Which preprocessors run for a renderer?"가 1위에서 4위로 내려감
- 순위 보정은 이 세트에서 상위 1개를 바꾸지 않았고, 상위 5개를 하나 줄임("convert markdown to html": 서로 부르는 `MarkdownTreeBuilder` 메서드들이 함께 올라가 `render_markdown`이 2위에서 6위로). 설계(2.5)대로 두고 이 결과를 적음. 세트가 사람이 쓴 것으로 바뀌면 보정 값을 다시 볼 것
- 새 검색이 상위 5개에 못 넣은 것: mdBook 6개("expand {{#include}} links in chapters", "create a new book with mdbook init", "delete the build output directory", "run an external renderer command", "where is book.toml read", "convert markdown to html"은 6위). 정답 함수에 요약이 없거나(`replace_all`, `clean::execute`, `CmdRenderer::render`의 요약은 trait 문서 문장), 질문 단어가 코드에 없는 경우(`book.toml`은 `Config::from_disk`의 요약에 없음)
- 상위 1개가 main보다 나빠진 것: strata "표준 입력에서 업로드할 내용을 읽는 함수"(1 → 2, `cli_put`이 먼저), mdBook "convert markdown to html"(1 → 6), "take only a range of lines…"(1 → 2), "relative ../ path back to the root"(1 → 3), "rewrite .md links to .html"(2 → 3)
- BUILD-GUIDE 6장의 목표(top-5 80% 이상): 새 검색 합계 88.5%, mdBook만 81.3%

#### 4.2 56k 검색 시간 (headless Chromium, 1440×900)

합성 데이터 56k(`synth3.json`)를 main 바이너리와 새 바이너리로 각각 pack. 질문 8개(`f12 단계`, `k7 m3`, `합성 함수 입력을 읽어`, `다음 단계로 넘긴다`, `f4242`, `m9::f99 k3`, `f12 단계`, `xyz 없음`)를 검색 폼 제출로 차례로 넣음. "처리"는 제출 처리(엔진 검색, 결과마다 가장 가까운 커맨드, 결과 패널 갱신)까지의 동기 시간, "두 프레임"은 그 뒤 두 프레임까지. 부하 4.5~6.7.

| 경우 | 실행 | 첫 검색 처리 | 검색 처리 중앙값 / 최대 | 두 프레임 중앙값 / 최대 |
|---|---|---|---|---|
| main, 첫 화면 4초 뒤 | 4 | 75.3~120.2ms | 25.1 / 120.2ms | 38.7 / 137.9ms |
| 새 검색, 첫 화면 4초 뒤(색인을 쉬는 시간에 다 만든 뒤) | 4 | 12.1~18.5ms | 6.5 / 19.1ms | 21.2 / 46.8ms |
| main, 첫 화면 바로 | 3 | 79.5~158.5ms | 27.9 / 158.5ms | 46.3 / 345.3ms |
| 새 검색, 첫 화면 바로(첫 검색이 색인을 마저 만듦) | 3 | 242.0~379.9ms | 6.1 / 379.9ms | 26.3 / 569.0ms |

- 엔진만(같은 조건의 CPU 프로파일, 색인을 다 만든 뒤 8번): 새 검색 `search` 합계 26ms(번당 약 3ms). main은 403ms(첫 검색의 색인 만들기 포함)
- 색인이 다 되는 때: 첫 화면 뒤 0.7초에 검색하면 아직 243.5ms, 1.2초면 12.3ms(부하 6.1~6.7, 한 번씩). 첫 화면 뒤 1초 안팎이면 다 됨
- 색인 한 조각(1000개): Node의 같은 wasm으로 58조각, 합계 336ms, 중앙값 4.9ms, 최대 29.4ms(부하 6.8)
- 첫 화면 뒤 긴 작업(50ms 이상, Long Tasks API): main 50~212ms, 새 검색 51~172ms. 두 판 모두 페이지가 처음에 하는 일(지도 그리기 등)이 있어 색인 조각만 따로 가르지는 못함
- 기준(검색 한 번 50ms 이내): 색인을 다 만든 뒤에는 처리 최대 19.1ms, 두 프레임까지 최대 46.8ms로 맞음. 첫 화면이 뜨자마자(1초 안) 검색하면 첫 검색이 242~380ms로 맞지 않음
- 합성 데이터의 요약은 모든 함수에 같은 말이 들어 있어서 `합성 함수 입력을 읽어`, `다음 단계로 넘긴다`는 idf가 0에 가까워 결과가 없음(점수 × 100이 0). main은 6개를 보였음

#### 4.3 첫 화면 (56k, headless Chromium)

같은 실행에서 커맨드 목록이 나올 때까지(`#catalog button.cmd`).

| 판 | 실행 | 중앙값 | 범위 |
|---|---|---|---|
| main | 7 | 1,484ms | 1,363~2,455ms |
| 새 검색 | 7 | 1,460ms | 1,290~2,235ms |

색인은 첫 프레임 뒤에 시작하므로 첫 화면 시간에 들지 않음. 부하 때문에 두 판 모두 1.5초를 넘는 실행이 있음.

#### 4.4 크기

| 항목 | main | 새 검색 | 차이 |
|---|---|---|---|
| `viewer/dist/atlas.wasm` | 1,642,109 B | 1,690,138 B | +48,029 B (+2.9%) |
| `viewer/dist/app.js` | 154,022 B | 155,044 B | +1,022 B |
| `viewer/dist/engine.js` | 48,182 B | 48,826 B | +644 B |
| 56k pack HTML | 11,416,039 B | 11,442,761 B | +26,722 B |
| mdBook 데이터 | 583,637 B | 585,275 B | +1,638 B (`doc` 11개) |
| uv 데이터 | 14,917,290 B | 14,948,219 B | +30,929 B (+0.21%, 함수 7,608개 중 `doc` 181개, 28,172자, 가장 긴 것 460자) |

#### 4.5 uv (Node, 같은 wasm)

함수 7,608개. 첫 검색(색인 만들기 포함) 새 검색 65ms, main 20.6ms. 그 뒤 검색 새 검색 0.2~0.6ms, main 0.9~5.5ms(부하 10.3). uv 질문 세트는 없어서 적중률은 재지 않음.

### 5. 바뀐 정답 파일과 화면 비교 항목

#### 5.1 정답 파일

`golden/snapshots.json`, `golden/diffs.json`은 다섯 사례 모두 그대로. 바뀐 것은 `golden/search.json` 다섯과 extract-mini 데이터 한 줄.

- 모든 질문의 `tokens`: 한국어가 두 글자 쌍으로 나옴(`디스크` → `디스 스크`), 영어 불용어가 빠짐(`store an item` → `store item`), 식별자가 나뉨(`MemStore` → `mem store memstore`), 복수형이 줄어듦(`metrics` → `metric`)
- 모든 결과의 점수: 정수 키워드 점수에서 보정한 BM25F × 100으로
- strata(20개 중 결과가 바뀐 것)
  - 예시 질문 넷은 1위가 그대로(`purge`, `wal_fsync`, `peer_append`, `require_token`). 아래 순위는 요약과 키워드가 겹치는 정도에 따라 바뀜(삭제 질문의 `engine_delete`와 `delete_object` 순서, 디스크 질문에 `bloom`, `cache_load`가 들어옴). 토큰 질문의 5, 6위에 `grpc_compact`, `admin_client`(요약의 "토큰")가 `health`, `grpc_append` 대신 들어옴
  - `WAL`: 동점이라 함수 순서로 `engine_put`이 1위였던 것이 이름에 `wal`이 있는 `wal_append`로
  - `wal append`: 이름이 맞는 `wal_append` 다음에 이름에 `append`가 있는 `peer_append`, `grpc_append`
  - `Put 경로`: 이름에 `put`이 있는 넷이 위로, `read_input`(키워드 `put`만)이 5위로 내려감. `ΣΑΣ put`, `😀 put`은 이름의 넷만 남고 `read_input`이 빠짐(점수가 같은 다섯째 자리가 없음)
  - `compaction은`: `compactor`가 1위에서 2위로. 앞부분 색인어 찾기(`compaction` → `compact`)가 키워드 `compact`를 찾고, 이름 `compaction_timer`인 `compact_timer`가 1위
  - `token bucket`: 동점 여섯에서 두 단어가 다 맞는 쪽이 위로. `list_buckets`가 새로 들어옴(이름의 `bucket`)
  - `레이트리밋은 어디야`: 결과 없음 그대로(절반 규칙이 없으면 `migrate` 등 여섯이 나왔음)
  - `부터까지`: `wal_replay`가 빠짐. main은 `wal_replay` 요약의 "처음부터"를 글자 포함으로 찾았고, 새 검색은 `처음부터` → `처음`으로 조사를 떼므로 `부터`가 남지 않음
  - `삭제하면 어디서 처리돼?`: 넷 그대로, 요약에 "삭제"가 있는 `flush_notify`가 5위로 들어옴
  - `grpc`: 같은 다섯이 이름에 `grpc`가 있는 순으로(`admin_client`, `grpc_compact`, `grpc_append` 다음에 `cli_compact`, `peer_append`). `metrics`는 그대로
- statechart-strata: strata 예시 질문 넷과 같은 방향. 복제 질문에서 `repair_range`가 5위로
- synth-small: `k7 m3`은 글자 포함으로 맞던 `f30~f32`(`m30` 등)가 빠지고 정확히 맞는 셋만. `f12 단계`는 글자 포함으로 맞던 `f120~f124`가 빠지고 `f12` 다음에 그래프 보정(`f12`에서 두 단계 안)으로 `f9`, `f15`. 모든 함수에 같은 말인 두 질문은 점수 2(0에 가까움)이고, 닿지 않는 함수 보정으로 `f5` 대신 `f9`가 6위
- extract-mini: `store an item`에서 `add_item`, `validate`가 빠지고 저장소 구현 여섯이 위로(이름의 `store`). `audit log`는 `audit_loop`, `write_audit`가 `add_item` 위로, `log::event`가 새로. `price with tax`는 `price_with_tax`, `shop_cli::price` 둘만. `MemStore`는 `MemStore` 셋 다음에 `FileStore` 셋(나뉜 `store`)
- extract-svc: `reserve stock`에 `svc_web::reserve`가 2위로(이름). `Inventory`는 동점이던 여섯에서 이름에 `inventory`가 있는 `svc_web::inventory`가 1위
- `fixtures/extract-mini/atlas-data.json`: `shop_core::validate`에 `doc` 한 줄("Checks an item before it is stored. Names must not be empty."). 다른 함수의 문서 주석은 한 문장이라 그대로. extract-svc는 그대로
- 터미널 화면 파일 `crates/atlas-tui/tests/screens/*/search.txt` 넷: 검색 결과 순서와 막대 길이, 설명 문구 한 줄

#### 5.2 화면 비교 항목 (`screencmp.mjs`, 1440×900)

statechart-strata는 기준이 없어서 main 바이너리로 pack해 먼저 만듦(205개).

| 사례 | 항목 | 다름 | 다른 항목 |
|---|---|---|---|
| strata | 234 | 4 | 예시 질문 넷의 검색 결과 |
| synth-small | 230 | 4 | 예시 질문 넷의 검색 결과 |
| extract-mini | 171 | 7 | `validate` 상세 넷(커맨드 셋에서 연 같은 함수, 요약 아래 "Names must not be empty."), 검색 셋(결과 없음 그대로, 설명 문구만) |
| extract-svc | 220 | 3 | 검색 셋(결과 없음 그대로, 설명 문구만) |
| statechart-strata | 205 | 4 | 예시 질문 넷의 검색 결과 |

검색 결과 항목은 5.1의 순서 변화와 설명 문구가 그대로 보이는 것. 다른 항목(커맨드 목록, 머리글, 영향 범위, 히스토리, 지도)은 다섯 사례 모두 그대로.

### 6. 재지 않은 것, 남은 것

- 질문 세트는 임시. 사람이 쓴 세트가 오면 바꾸고 다시 재야 함. 이 세트로 값을 고르지는 않았지만(첫 측정 뒤의 두 변경은 정답 파일을 보고 한 것), 쓴 사람과 고친 사람이 같음
- 데스크톱(WebKitGTK)에서는 재지 않음. `requestIdleCallback`이 없으면 100ms마다 1000개씩 만들어 56k는 약 6초 걸림(계산으로 낸 값, 재지 않음)
- 첫 화면이 뜨자마자 하는 검색은 50ms 기준을 넘음(242~380ms). 줄이려면 색인을 worker의 두 번째 엔진(`pageHelper`)에서 만들거나 조각을 더 일찍 시작해야 함
- 파일 맨 위 `//!`(모듈 문서)는 넣지 않음. mdBook과 uv에 940줄 있음. 함수마다 넣으면 같은 글이 반복되므로, 파일 단위 항목이 생기면 그쪽이 맞음(이번 형식 변경 범위 밖)
- 한국어 질문을 영어 코드(실제 저장소)에 맞추는 것은 못 함. 한국어 요약(2.4)이나 임베딩이 있어야 함
- 감시(`scripts/watch.mjs`)는 다시 돌리지 않음. 같은 SCIP에서 보고서가 같음을 대신 봄
- 11-1(지도 클릭)이 기준으로 삼는 "화면 비교 항목 855개 그대로"와 겹침: 이 묶음이 들어가면 strata, synth-small, extract-mini, extract-svc의 18개 항목과 검색 정답 파일이 바뀜. 옮길 때 기준을 이 결과에 맞춰야 함

### 7. 영역 밖에서 고친 파일

- `crates/atlas-tui/src/draw.rs`: 검색 결과 아래 설명 문구 한 줄("키워드 일치로 순위를 매깁니다" → 지금 규칙). 엔진 검색을 같이 쓰므로 틀린 설명이 남지 않게 함
- `crates/atlas-tui/tests/screens/{strata,synth-small,extract-mini,extract-svc}/search.txt`: 위 문구와 바뀐 검색 결과
- `crates/atlas-engine/src/graph.rs`: 검색이 부르는 두 함수만 더함
- `README.md`: 폴더 표에 `watch/questions/` 한 줄

## 11-5 터미널과 상태 차트 다듬기 결과

계획: `docs/PLAN-rust-11.md`의 11-5. 고친 곳은 `crates/atlas-tui`, `viewer/src/app/chart.tsx`, `viewer/dist`, `fixtures/statechart-strata`. 측정은 모두 2026-11-26 04:50~05:35에 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음 넷이 같은 VM에서 빌드하던 때라 부하 평균(`uptime`의 1분 값)이 3.7~24로 오르내렸고, 표마다 부하를 적음.

### 기준

| 기준 | 결과 |
|---|---|
| `timing` example이 스냅샷 하나뿐인 데이터를 다룸 | 지킴. uv 데이터(`uv-new.json`, 커맨드 85, 스냅샷 1)에서 세 번 모두 끝까지 돌고 종료 코드 0. 시작 커밋의 example은 같은 데이터에서 `snapshot 2 of 1`로 패닉한 뒤 멈춰 120초 제한에 걸림(종료 124) |
| uv에서 터미널 시간을 표로 씀 | 지킴. 아래 "측정"의 첫 표. 열기 150~210ms, 키 109개 중앙값 3.0~6.1ms, 최대 14.5~22.1ms |
| statechart-strata의 겹치는 전이가 따로 보임(화면 비교 항목으로 확인) | 지킴. 같은 두 상태 사이 전이 두 쌍(Put/Crash, Delete/Expire)의 가운데 60% 구간 최소 거리가 1.3~1.4px에서 39.7~42.8px로. 바뀐 차트 항목 8개를 아래 "화면 비교 항목 변화"에 하나씩 적음 |
| 상태 차트가 없는 데이터의 터미널 화면 파일과 화면 비교 항목 그대로 | 지킴. `tests/screens/`의 네 사례 52개 파일 바뀐 것 없음. 화면 비교 항목 234, 230, 171, 220개 모두 `base10-*.json`과 같음(다른 항목 0, 콘솔 로그 0) |
| 데스크톱에서 상태 차트 탭이 열리고 전이를 누르면 강조됨 | 지킴. 이 묶음으로 빌드한 데스크톱(WebKitGTK, Xvfb)에서 xdotool로 실제 마우스를 눌러 탭을 열고 Expire 전이를 누르니 DELETE 커맨드 지도에서 `Engine::delete`에 보라색 테와 범례가 생김. 방법은 아래 "데스크톱 확인" |
| 터미널 상태 차트 보기와 새 화면 정답 파일 | 지킴. `s` 키. `tests/screens/statechart-strata/` 6개 파일(새로) |

### 바꾼 것

#### `timing` example이 멈추던 까닭과 고침 (`crates/atlas-tui/examples/timing.rs`)

- 패닉 자리: 회차가 끝난 뒤 "한 번의 계산을 단계별로" 재는 곳이 `h0 - 2`와 `h0 - 1` 스냅샷을 비교함. `h0`는 `target().2.max(4)`라 스냅샷이 하나여도 4가 되고, 스냅샷 2를 찾다 `snapshot 2 of 1`로 패닉함
- 멈춘 까닭: 측정은 `std::thread::scope` 안에서 돌고, 작업 스레드는 앱이 가진 송신자(`app.worker`)가 놓일 때 끝남. 앱은 scope 밖의 값이므로 패닉으로 풀릴 때 송신자가 놓이지 않음. scope는 끝나기 전에 모든 스레드를 기다리므로 패닉 메시지만 찍고 영원히 기다림. 이 자리만 막는 고침은 다른 자리의 패닉(10-3이 만난 커맨드 필터 패닉처럼)에서 같은 식으로 멈춤
- 고침
  - 측정 본문을 `catch_unwind`로 감싸고, 패닉이든 아니든 `app.worker`를 놓은 뒤 패닉을 다시 던짐. 어디서 패닉해도 멈추지 않고 끝남
  - 회차는 스냅샷이 넷 이상일 때만 돎(`[` 세 번이 갈 곳이 있어야 함). 아니면 "rounds: skipped"를 찍음. 시작 커밋 example은 스냅샷 하나에서 회차의 `[`가 아무것도 하지 않아 0ms와 뜻 없는 값을 찍었음
  - 단계별 시간은 스냅샷 수에 맞는 요청을 씀. 하나면 그 스냅샷만(`view, stats, search index, crates`), 둘이면 0..1, 셋 이상이면 전처럼
  - 계산 중 커서 유지 확인은 스냅샷이 하나면 `[` 대신 `d`(같은 스냅샷을 다시 계산함)로 함
  - 새 줄: 함수에 가장 많이 닿는 커맨드를 골라 Enter, 트리 끝, PgUp, Home 시간. uv는 `bin:uv`(함수 5,590개)
- 스냅샷이 넷 이상인 데이터(56k)에서는 회차와 단계가 전과 같은 요청을 씀(`h0`를 마지막 스냅샷으로 자르는 것만 더함)

#### `repo-atlas tui`도 같은 식으로 (`crates/atlas-tui/src/lib.rs`)

- `run`의 이벤트 고리도 같은 구조(scope 안의 작업 스레드, 송신자는 앱에)라 그리는 중 패닉이 나면 터미널을 되돌린 뒤 멈춘 채 남았을 것. 이벤트 고리를 `catch_unwind`로 감싸 송신자를 놓고 패닉을 다시 던짐. 정상 경로는 그대로

#### 같은 두 상태 사이 전이 (`viewer/src/app/chart.tsx`)

- 원인: 배치(`ENG.layout`, atlas-layout)는 같은 두 상태 사이 전이에 같은 경로를 주고 끝점만 포트 하나(10px) 떨어뜨림. 두 선이 10px 간격으로 나란히 가고 가운데에서는 1.3px까지 붙음. 두 번째 이름표는 선 위에 자리가 없어 옆으로 밀려 24~35px 떨어진 곳에 놓여, 어느 선의 이름표인지 알기 어려웠음
- 고침: 배치 뒤에 `spread`가 같은 두 상태(방향은 따지지 않음) 사이 전이를 묶고, 각 전이를 서로 다른 쪽으로 휨. 간격은 가장 긴 action 이름표 폭 + 8px(최대 90px)이라 이름표가 각자 선 위에 나란히 놓임. 이웃한 층 사이면 끝점 둘과 제어점 하나의 호로, 더 긴 경로면 꺾인 점들을 옆으로 옮김. 끝점은 배치가 준 포트 그대로. 한 상태로 되돌아오는 전이와 묶음이 하나인 전이는 손대지 않음
- 배치 엔진(atlas-layout, wasm)은 바꾸지 않음. `viewer/dist/atlas.wasm`은 바이트 단위로 같고 `app.js`만 154,022바이트에서 155,684바이트(+1,662)

#### 고정 사례에 같은 방향 평행 전이 (`fixtures/statechart-strata/`)

- 시작 커밋의 사례에는 같은 두 상태 사이 전이가 반대 방향 한 쌍(Put과 Crash)뿐이었음. 같은 방향 쌍을 보려고 action `Expire`(수명이 지난 키를 만료시킴, 삭제처럼 툼스톤을 씀)를 더함. `leader = "value", follower = "value"`에서 `leader = "tomb", follower = "value"`로 가서 Delete와 같은 두 상태를 같은 방향으로 이음. 새 상태는 없음
- `SPEC.tla`(정의와 `Next`), `graph.dot`(엣지 한 줄과 범례 한 줄), `report.md`(전이 수 8에서 9), `trace.json`(`Expire`: `engine_delete`, 메모에 "만료할 키를 고르는 코드는 이 목업 데이터에 없다"), 읽지 않는 `chart.mmd`와 `view.mjs`에 한 줄씩
- `atlas-data.json`은 시작 커밋의 `repo-atlas`로 `build --data <차트 뺀 사본> --statechart statechart/`를 돌려 다시 만듦. 바뀐 곳은 `statechart`의 전이 하나와 action 하나(12줄 더함)
- `expected.json`: 차트에 같은 두 가지, 보고서의 `transitions` 8에서 9, `actions` 6에서 7. 매핑 없는 action(Crash), 경로 밖 action(Repair), 검사 경고(`sc_action_unmapped`, `fn_unreachable`)는 그대로
- 이 사례의 `golden/`(snapshots, diffs, search)은 상태 차트를 담지 않아 바뀐 것 없음

#### 터미널 상태 차트 보기 (`crates/atlas-tui/src/chart.rs` 새 파일, `app.rs`, `draw.rs`)

- 데이터에 `statechart`가 있을 때만 `s`가 겹쳐 보이는 칸을 엶. 없으면 `s`는 아무것도 하지 않고, 키 줄과 도움말에도 `s`가 나오지 않음
- 칸의 내용: 상태(시작 상태 표시, 버그 경로의 상태는 빨강, 마지막 상태에 `[NoResurrection 위반]`), 전이마다 action과 두 상태, 그 아래 구현 함수(경로 밖 함수 표시, 이 스냅샷에 없는 함수, 구현 함수 없음), 엔진 보고(`chart_report`)의 구현 함수 없는 action, 어느 커맨드에서도 닿지 않는 함수가 있는 action, 전이가 없는 action, action 메모, 버그 경로 단계, 규칙(INVARIANT)과 검사 함수와 테스트, 상태 변수
- 전이나 함수에서 Enter: 웹 화면의 차트 탭처럼 구현 함수를 가장 많이 품은 커맨드의 호출 트리로 가서 그 커맨드가 닿는 첫 구현 함수를 펼쳐 보임. 어느 커맨드에서도 닿지 않으면 함수 칸에 보임. 구현 함수가 없는 전이(Crash)는 칸에 남고 키 줄에 "trace.json에 이 action을 구현하는 함수가 없습니다"
- 지도 강조 대신: 고른 전이의 구현 함수에 호출 트리에서 `[Put]`처럼 action 이름을 붙임. 다른 전이를 고르거나 칸에서 `x`를 누르면 지움
- 함수 칸: 상태 차트가 있는 데이터에서 그 함수가 구현하는 전이를 보임(웹 화면의 "이 함수가 구현하는 전이"). 고를 수 있는 줄이 아니라서 함수 칸의 링크 순서는 그대로
- README의 터미널 줄과 `build --statechart` 줄에 한 문장씩 더함

### 확인

- `scripts/check.sh` PASS(fmt, clippy `-D warnings`, 시험, 뷰어 dist 다시 빌드 비교, `golden.mjs --check`). 부하 8.9~9.2
- 화면 정답 파일: 기존 네 사례 52개 파일은 `UPDATE_SCREENS` 없이 그대로 통과(그 자리 계산과 작업 스레드 두 길). 새 `statechart_strata` 시험은 `start`, `help`, `chart`(열기, 이동, 끝, 닫기), `chart-go`(Put에서 Enter, 함수 칸, Crash에서 Enter, 닫기), `chart-off`(경로 밖 함수 `repair_range`, 표시하고 `x`로 지우기), `chart-narrow`(90x30) 6개 파일을 만들고 읽어 봄. 새 시험 `no_chart_without_statechart`: 차트가 없는 네 사례에서 `s`를 눌러도 화면이 같음
- 상태 차트 정답과 비교하는 다른 crate의 시험(`atlas-extract`, `atlas-model`, `atlas-engine`, `atlas-cli`)은 `expected.json`을 읽어 그대로 통과. 수를 직접 적어 둔 다섯 자리만 고침(아래 "범위 밖에서 고친 파일")
- 실제 터미널: tmux(160x45)에서 `repo-atlas tui fixtures/statechart-strata/atlas-data.json`. `s`로 칸이 열리고, 아래 화살표 14번으로 `Expire`에서 Enter를 누르니 DELETE 커맨드 트리의 `Engine::delete`에 `[Expire]`가 붙고 키 줄에 "Expire: 구현 함수 1개 중 1개가 DELETE /v1/objects/{bucket}/{key}에서 닿음", 함수 칸에 "이 함수가 구현하는 전이 2". `q`로 끝나고 종료 코드 0
- 잠금 파일: `Cargo.lock`, `viewer/package-lock.json`, `desktop/Cargo.lock` 바뀌지 않음. 새 의존성 없음

#### 데스크톱 확인 (WebKitGTK 2.52.6, Xvfb)

- 이 worktree에서 `cargo build --release --locked --manifest-path desktop/Cargo.toml`로 빌드(5분 19초)한 `repo-atlas-desktop`에 `fixtures/statechart-strata/atlas-data.json`을 엶. `xvfb-run -a -s "-screen 0 1920x1200x24" dbus-run-session --`, `NO_AT_BRIDGE=1`, 캐시와 설정 폴더는 `XDG_CACHE_HOME`, `XDG_CONFIG_HOME`로 작업 폴더 아래에 둠
- 탐침(`REPO_ATLAS_PROBE`, 프로그램으로 누름): 상태 6, 전이 선 9, 이름표 9. 평행 쌍의 가운데 구간 최소 거리 Put/Crash 39.7px, Delete/Expire 42.8px(Chromium과 같은 값). 전이 9개를 하나씩 눌러 Put, Replicate 둘, Delete, Expire, Purge 둘은 커맨드 지도로, Repair는 전체 저장소 지도로 가서 구현 함수에 테를 침. Crash는 차트에 남고 "trace.json에 이 action을 구현하는 함수가 없습니다"
- 실제 입력: 앱을 띄우고 15초 뒤 xdotool로 창 좌표(메뉴 막대 26px를 더함)에 마우스를 옮겨 `상태 차트` 탭을 누르고, 2초 뒤 Expire 이름표를 누름. 페이지 안의 탐침은 클릭을 기다리다 탭이 열린 것(15.7초)과 지도에 `sc-impl` 테가 생긴 것을 보고 끝냄. 결과: DELETE 커맨드 지도, 테 `engine_delete` 하나, 지도 범례 "상태 차트 전이의 구현 함수" 보임. `import -window root`로 찍은 화면에서도 차트의 휜 두 쌍과 지도의 보라색 테를 눈으로 봄
- 처음 한 번 탭을 연 시간은 페이지가 뜨자마자 누른 경우 2,840ms였음(부하 7.8). 페이지가 뜨고 1초 기다린 뒤 잰 아래 표의 값과 차이가 커서 따로 적음. 까닭은 가르지 않음

### 측정

#### uv 터미널 시간 (`cargo run --release -p atlas-tui --example timing -- uv-new.json`, 200x50)

uv 데이터는 10-5의 `uv-new.json`(14.9MB, 커맨드 85, 스냅샷 1). 세 번 돌림(05:30:31~05:30:37, 부하 8.2~8.4).

| 항목 | 1회 | 2회 | 3회 |
|---|---|---|---|
| 읽기와 파싱 | 88ms | 117ms | 116ms |
| 앱 만들기 | 55ms | 79ms | 67ms |
| 첫 그리기 | 6ms | 14ms | 11ms |
| 열기 합계 | 150ms | 210ms | 194ms |
| 키 109개 중앙값 | 6.1ms | 3.0ms | 4.1ms |
| 키 109개 최대 | 22.1ms | 16.8ms | 14.5ms |
| 다시 계산(히스토리 Enter, `b`, `h`, `d`)이 보일 때까지 최대 | 54ms | 55ms | 47ms |
| 결과 넣기와 그리기(앱 스레드) 최대 | 6.3ms | 11.7ms | 7.2ms |
| 가장 큰 커맨드 `bin:uv`(함수 5,590개, 트리 267줄) Enter | 11.4ms | 4.3ms | 11.3ms |
| 같은 커맨드 트리 끝, PgUp, Home | 6.1~12.4ms | 2.5~5.2ms | 7.3~10.5ms |
| 한 번의 계산 합계(단계별 세 번) | 33~34ms | 14~17ms | 26~30ms |
| 계산 중 커서 유지(커맨드 목록, 트리, 함수 칸) | 그대로 | 그대로 | 그대로 |

- 스냅샷이 하나라 비교 구간을 바꾸는 회차(`[` 한 번, 세 번)는 잴 수 없음. "다시 계산"은 같은 스냅샷을 작업 스레드가 다시 만드는 시간
- 단계별(9회): 스냅샷 4~11ms, 커맨드 목록 수치 2~6ms, 검색 색인 5~12ms, crate 번호 3~9ms, 최단 경로 1ms
- 키 처리 기준(구간을 바꾸는 키 50ms 이내, 8단계)은 uv에서 모든 키가 22.1ms 이내라 지킴
- 같은 example을 시작 커밋 코드로 돌리면 키 목록까지는 끝나고(키 109개 중앙값 10.4ms, 최대 42.1ms. 그 실행의 부하는 따로 적지 않았고 앞뒤에 본 값이 17.7과 22.9) 회차는 0ms를 찍은 뒤 단계별 시간에서 패닉하고 멈춤

#### 56k (`synth3.json`)에서 고친 example이 그대로 도는지

한 번 돌림(05:30:43~05:31:53, 부하 8.5에서 6.7). 회차와 단계가 전처럼 돌고 커서 셋 모두 그대로.

| 항목 | 값 |
|---|---|
| 열기 합계 | 2,133ms(읽기 350, 앱 1,771, 첫 그리기 12) |
| 키 109개 | 중앙값 8.1ms, 최대 52.7ms |
| 구간 바꿈 7번, 결과가 보일 때까지 최대 | 1,741ms |
| 회차 다섯 중앙값 | `[` 1,512ms, 같은 구간 한 번 1,515ms, `[` 세 번 1,428ms(0.94배), 150ms 간격 마지막 키부터 1,435ms |
| 한 번의 계산 단계별(세 번) | 합친 스냅샷 235~252, 비교 285~305, 수치 155~175, 검색 색인 58~61, crate 번호 17~19, 최단 경로 11~17, 합계 775~807ms |

- 9-4가 부하 2.2~4.9에서 잰 `[` 한 번 786~865ms보다 느림. 이번에는 부하가 8 안팎이었고, 터미널 계산 코드는 바꾸지 않음(트리 줄마다 상태 차트 표시를 묻는 한 줄만 더함. 차트가 없으면 바로 돌아옴)

#### 상태 차트 화면 (headless Chromium 1440x900)

`<scratch>/w11-5/probe-pairs.js`. 시작 커밋 코드와 새 고정 사례(`mainview-newfx.html`), 이 묶음(`new-sc.html`)을 견줌. 선의 위치라 부하와 상관없는 값이고, 마지막 실행 때 부하 6.0.

| 항목 | 시작 커밋 | 이 묶음 |
|---|---|---|
| Put/Crash 가운데 60% 구간 최소 거리 | 1.3px | 39.7px |
| Put/Crash 가운데 점 사이 | 10.0px | 56.0px |
| Delete/Expire 가운데 60% 구간 최소 거리 | 1.4px | 42.8px |
| Delete/Expire 가운데 점 사이 | 10.0px | 62.7px |
| Crash 이름표에서 자기 선까지 / 짝 선까지 | 23.9px / 33.2px | 0.0px / 38.4px |
| Expire 이름표에서 자기 선까지 / 짝 선까지 | 34.5px / 44.4px | 0.0px / 40.2px |
| 이름표끼리, 이름표와 상태 상자 겹침 | 없음 | 없음 |

#### 데스크톱 상태 차트 (Xvfb, 위 데스크톱, 각 11번)

그래프 지도에서 탭을 눌러 두 프레임까지, 차트에서 전이(Put, Expire 번갈아)를 눌러 지도가 나오고 두 프레임까지.

| 페이지 | 탭 열기 | 전이 눌러 지도까지 | 부하 |
|---|---|---|---|
| JSON을 열어 데스크톱이 묶은 페이지(이 묶음 뷰어) | 63~101ms | 94~190ms | 11.1~13.1 |
| 이 묶음 `pack` HTML | 59~99ms | 94~231ms | 8.4~9.5 |
| 시작 커밋 뷰어로 묶은 HTML(새 고정 사례) | 60~157ms | 87~190ms | 9.5~10.6 |

- 휜 선을 그리는 일로 느려진 것은 부하 차이 안에서 보이지 않음

### 정답 파일과 화면 비교 항목 변화

- 엔진 정답 파일(`fixtures/*/golden/`): 바뀐 것 없음. `golden.mjs --check` PASS
- `fixtures/statechart-strata/expected.json`: Expire 전이와 action, 보고서 수 두 개(위 "고정 사례에 같은 방향 평행 전이"). 손으로 쓴 정답에 새 경우를 더한 것
- 터미널 화면 파일: 기존 52개 그대로. 새 `tests/screens/statechart-strata/` 6개
- 화면 비교 항목(`probe7.js`): 차트가 없는 네 사례는 그대로. statechart-strata는 시작 커밋 코드와 시작 커밋 사례로 기준을 먼저 만듦(`base11-statechart-strata.json`, 205개). 이 묶음과 견주면 다른 항목 1개 `cmd del fn7`(`Engine::delete`의 함수 칸)가 "이 함수가 구현하는 전이 1"에서 "2"가 되고 Expire 줄이 더해짐. 고정 사례에 Expire를 더해서 생긴 것이고, 시작 커밋 코드에 새 사례를 넣은 페이지와 견주면 다른 항목 0
- 상태 차트 탭 항목(`<scratch>/w11-5/probe-chart.js`, 37개, 상태 위치, 전이 경로, 이름표 위치, 패널 글, 전이마다 누른 결과): 시작 커밋 코드에 새 사례를 넣은 페이지와 견주어 8개가 다름
  - `line 0`(Put), `line 2`(Crash): 10px 간격 S자 두 줄이 각각 왼쪽과 오른쪽으로 휜 호가 됨. 끝점은 그대로
  - `line 3`(Delete), `line 4`(Expire): 같은 식으로 왼쪽과 오른쪽 호
  - `label 0`, `label 2`, `label 3`, `label 4`: 각 이름표가 자기 호의 위에 놓임. Crash와 Expire 이름표는 전에 선에서 24~35px 떨어진 옆자리였음
  - 그 밖의 상태 위치, 다른 전이 다섯, 패널 글, 전이마다 누른 결과(지도, 범위, 테를 친 함수)는 같음
- 시작 커밋 사례와 견주면 차트 항목 27개가 다름. 같은 27개가 시작 커밋 코드에 새 사례만 넣어도 바뀜: 상태 넷의 위치, 전이 경로와 이름표 여덟 쌍(Expire 엣지가 배치에 들어감), 패널 글(action 7), 전이 번호가 하나씩 밀린 `pick 4`, `pick 5`, `pick 7`, `pick 8`, 새 `line 8`, `label 8`. 그중 위 8개가 이 묶음의 휘기로 한 번 더 바뀜

### 남은 것

- uv 데이터는 스냅샷이 하나라 비교 구간을 바꾸는 회차와 비교 단계 시간(합친 스냅샷, 비교)은 재지 못함. 히스토리가 있는 uv 데이터는 이 VM에 없음(10-3의 것은 남아 있지 않음)
- 터미널 측정은 부하 8 안팎에서만 함. 조용할 때 다시 재지 않음
- 평행 전이를 휘는 간격은 최대 90px. 같은 두 상태 사이 전이가 넷 이상이면 바깥 호가 이웃 상태나 다른 선과 겹칠 수 있음. 셋 이상인 경우와 같은 층 안의 평행 전이는 시험하지 않음. 한 상태로 되돌아오는 전이(자기 고리)는 배치가 주는 대로 둠
- 휜 호가 다른 전이 선을 가로지를 수 있음(statechart-strata에서 Delete 호가 Repair 선을 지남). 이름표는 상태 상자와 다른 이름표만 피하고 선은 피하지 않음
- 데스크톱에서 처음 한 번 탭을 연 시간(2,840ms, 페이지가 뜨자마자)이 왜 긴지 가르지 않음
- 터미널 상태 차트는 상태 그림을 그리지 않고 목록으로만 보임. 상태를 골라 드나드는 전이를 보는 기능(웹 화면에는 있음)은 없음
- `repo-atlas tui`의 패닉 처리 고침은 시험하지 않음(패닉을 일으킬 길이 없음). `timing` example에서 같은 구조가 멈추지 않는 것만 확인함

### 범위 밖에서 고친 파일

- `crates/atlas-extract/tests/statechart.rs`: action 목록과 정의 목록에 `Expire`, DOT 엣지 수 8에서 9
- `crates/atlas-model/tests/statechart.rs`: 전이 수 8에서 9
- `crates/atlas-engine/tests/statechart.rs`: 시험이 하나씩 더한 뒤의 수(전이 10, action 8)
- `crates/atlas-cli/tests/cli.rs`: `build` 출력 줄의 "전이 9, action 7"
- 넷 모두 고정 사례에 Expire를 더해 바뀐 수만 고침. 시험 내용은 그대로
- `README.md`: 터미널(`tui`) 줄과 `build --statechart` 줄에 한 문장씩

## 남은 것 (모아 둠)

- 데스크톱 클릭: 커맨드 지도에서 쉬지 않고 누르면 첫 클릭이 100ms를 조금 넘음(107~128ms). 남은 시간은 JS 밖의 WebKit 배치, 그리기, llvmpipe 합성이고, 오른쪽 패널이 크게 바뀔 때 큼. GPU가 있는 데스크톱에서는 재지 않음. 데스크톱에서 canvas 지도의 끌기, 휠, 미니맵, 키보드는 확인하지 않음
- 검색: 질문 세트가 에이전트가 쓴 임시 세트임. 사람이 쓴 질문 세트 30~50개가 오면 다시 잼. 첫 화면 뒤 약 1초 동안의 검색이 242~380ms. 데스크톱(WebKitGTK)에서는 검색을 재지 않음. uv와 qdrant의 검색 품질은 재지 않음. 터미널은 비교를 바꾼 뒤 첫 검색이 색인을 만듦
- 엣지: 제네릭 함수의 타입 인자는 저장소 안 호출로만 정함(사용자가 정함). 구조체 리터럴 수신자, 클로저 반환값, 연관 타입, trait 기본 메서드 안의 `self` 호출은 좁히지 못함. `?` 규칙은 `.into()`, `Result` 별칭, 밖의 crate 호출에 쓰지 않음. qdrant에서 바뀐 엣지는 표본 판정하지 않음
- 닿지 않는 함수: uv 1,889개, qdrant 4,359개. 가장 큰 몫은 라이브러리가 부르는 밖의 trait 구현(`Display`, `From`, serde 등)이고 지금 규칙으로는 엣지를 잇지 않음
- 큰 저장소: rust-analyzer 색인이 커밋 하나에 qdrant 353~615초, uv 약 10분이고 대부분 한 코어로 색인을 쓰는 시간. 데이터를 그대로 두고 줄이는 설정을 찾지 못함. `--jobs 2`는 메모리가 16GB를 넘음. uv에서 `--jobs 2`, 3 이상은 재지 않음. 기본이 아닌 기능 아래 코드는 색인되지 않음
- 상태 차트: 실제 statechart 산출물과 TLC 출력으로 시험하지 않음. 평행 전이 셋 이상, 같은 층 안의 평행 전이, 자기 자신으로 가는 전이는 시험하지 않음. 데스크톱에서 페이지가 뜬 직후 첫 탭 열기가 2,840ms 걸린 까닭을 찾지 않음
- 터미널: uv는 스냅샷이 하나라 비교 구간 시간을 재지 못함
- 범위 밖으로 둔 것: LLM 의미 보강(한국어 요약, 예상 질문), 임베딩, 설치 파일과 서명 배포, macOS와 Windows 빌드
