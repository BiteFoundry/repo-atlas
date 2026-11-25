# Rust 전환 9단계 결과: 첫 화면 속도, 실제 저장소 감시, 추출 보강, 앱 다듬기

계획: `docs/PLAN-rust-9.md`. 측정은 모두 2026-11-25, 이 저장소의 개발 VM에서 함.

## 진행

- 네 묶음을 하위 에이전트 넷이 각자 git worktree에서 나란히 진행함(21분~73분). 끝난 차례대로 9-3, 9-2, 9-4, 9-1을 main에 옮김(cherry-pick). 충돌은 `README.md`의 `tui` 줄 하나였고 두 쪽 내용을 모두 남김
- 아래 9-1~9-4 절은 각 에이전트가 쓴 결과이고, 시간은 다른 에이전트가 빌드하던 중에 잰 것(부하 평균 2~16). 합친 뒤 다른 일이 없을 때 다시 잰 값을 먼저 둠

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 9-1 첫 화면 속도 | 56k pack HTML이 Chromium에서 1.5초, 데스크톱에서 3.0초 안에 커맨드 목록. 화면 비교 항목 635개와 정답 파일 그대로 | 지킴. Chromium 1.08~1.21초, 데스크톱 2.08~2.23초. 635개 모두 같음(Chromium, WebKitGTK). `repo-atlas pack` 결과는 같은 뷰어에서 바이트 단위로 같음 |
| 9-2 실제 저장소 감시 | 공개 저장소 셋 이상의 기준 수치, 같은 커밋은 통과, 다른 커밋이나 바꾼 기준은 실패 | 지킴. 넷(mdbook, rust-playground, tokio-console, rustypaste). 다른 커밋과 고친 기준에서 종료 1과 바뀐 수치 표 |
| 9-3 추출 보강 | 새 커맨드가 손으로 쓴 정답과 같음, 다른 고정 사례 정답 파일과 mdBook 결과 그대로 | 지킴. extract-svc 커맨드 13개에서 19개(gRPC 5, TIMER 4). strata, synth-small, extract-mini와 mdBook은 바이트 단위로 같음 |
| 9-4 앱 다듬기 | 56k에서 `[` 세 번이 한 번의 1.2배 안, 계산 중 옮긴 커서 유지, 데스크톱 파일 메뉴와 최근 파일, 캐시 크기 제한 | 지킴. 세 번 797ms, 한 번 782ms(1.02배). 메뉴와 캐시는 Xvfb에서 xdotool로 확인 |

## 합친 뒤 다시 잰 값 (56k, 부하 평균 1.5~3.1)

| 항목 | 8단계 끝 | 9단계 |
|---|---|---|
| Chromium(headless, 1440x900), 페이지 시작부터 커맨드 목록 | 2.07~2.17초(이전 판, 같은 때 번갈아 6번) | 1.08~1.21초(6번). 두 프레임 뒤 1.17~1.30초 |
| 데스크톱, pack HTML을 열고 커맨드 목록까지(프로세스 시작부터) | 3.66~3.76초(이전 판 실행 파일과 페이지, 번갈아 5번) | 2.08~2.23초(5번) |
| 데스크톱, JSON 처음 열기 | 5.57~5.62초(8단계 결과) | 3.95~4.41초(2번). 패킹 끝 0.77~0.93초 |
| 데스크톱, 같은 JSON 두 번째 열기(캐시) | 3.80~3.83초(8단계 결과) | 2.17~2.22초(2번) |
| 터미널, 구간을 한 번 바꿈(`[`) | 0.70~0.82초 | 가운데 값 782ms |
| 터미널, `[` 세 번 연달아 | 1.35초 | 가운데 값 797ms(한 번의 1.02배). 150ms 간격으로 누르면 마지막 키 뒤 766ms |
| 실제 저장소 감시 넷, 저장소와 의존성 캐시가 있을 때 | 없음 | 76초, 최대 메모리 2.25GB. 색인이 14.0~27.9초로 거의 전부 |

- Chromium과 데스크톱은 9단계 시작 커밋(272ec77)의 페이지와 실행 파일(9-1 에이전트가 남긴 것)을 새 판과 번갈아 돌림. 페이지 맨 앞에 넣은 스크립트가 `#catalog button.cmd`가 생기는 때를 잼
- 9-1 에이전트가 부하 속에서 잰 데스크톱 값은 16번 중 한 번 3.11초였음. 합친 뒤 다른 일이 없을 때는 5번 모두 2.3초 안쪽
- 데스크톱의 두 번째 열기와 pack HTML 열기가 거의 같아짐(2.2초). 8단계의 페이지 캐시와 9-1의 빠른 시작이 함께 들어간 결과

## 합치면서 한 것

- `scripts/watch.mjs`가 9-3의 새 보고서 항목 `adapters.timers`도 비교하게 하고, `watch/baseline.json`을 합친 main으로 다시 만듦. 바뀐 것은 저장소마다 `adapters.timers: 0`이 더해진 것과 `repoAtlas` 커밋뿐. 네 저장소에 주기 작업 루프가 없어 9-3의 추출 변경으로 바뀐 수치는 없음
- `docs/BUILD-GUIDE.md` 2.2의 "아직 없는 것: 내부 트리거"를 지금 하는 것으로 고침(9-3이 9-2와 겹치지 않게 남겨 둔 것)
- 9-1이 `crates/atlas-model/src/packed.rs`의 `encode`를 넷으로 나눔. 계획의 "더하기만"을 조금 넘지만 결과 바이트가 같아(`cmp`) 그대로 받음
- 9-4가 `xdotool`을 apt로 설치함(Xvfb에서 키 보내기)

### 확인

- `scripts/check.sh` PASS, `scripts/check-desktop.sh` PASS
- 웹 화면: 고정 사례 셋을 합친 main으로 패킹해 비교 항목 635개를 headless Chromium에서 돌림. 7단계 결과와 모두 같음
- 데스크톱: 같은 비교 항목을 WebKitGTK(Xvfb)에서 돌림. 9-4가 메뉴 막대를 더해 웹뷰가 26px 줄었지만 635개 모두 같음
- 뷰어 wasm: 새 대상 폴더에서 `scripts/build-viewer.sh`로 다시 빌드해 커밋된 `atlas.wasm`(1,605,978바이트)과 sha256이 같음
- 잠금 파일: 루트 146개, desktop 416개, extract-mini 111개, extract-svc 145개, npm 110개 모두 2026-11-11 이전 판
- 실제 저장소 감시: 합친 main으로 네 저장소 모두 기준 안(종료 0)

## 9-1 첫 화면 속도 결과

계획: `docs/PLAN-rust-9.md`의 9-1. 측정은 모두 2026-11-25, 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음의 에이전트가 같은 VM을 쓰던 때라, 이전 판과 새 판을 번갈아 돌려 같은 때의 값끼리 비교함. 표마다 잴 때의 부하 평균(`/proc/loadavg`의 1분 값)을 적음.

### 기준

| 기준 | 결과 |
|---|---|
| 56k pack HTML, headless Chromium에서 커맨드 목록까지 1.5초 이내 | 지킴. 1,237~1,377ms(6번, 가운데 값 1,287ms, 부하 1.9~2.1). 이전 판은 같은 때 2,187~2,806ms |
| 데스크톱(pack HTML), 프로세스 시작부터 커맨드 목록까지 3.0초 이내 | 거의 지킴. 마지막 빌드로 16번 재서 15번이 2,605~2,950ms, 한 번 3,111ms(부하 2.1). 이전 판은 같은 때 3,714~3,958ms |
| 데스크톱 JSON 처음 열기의 패킹을 줄임, `repo-atlas pack` 결과는 바이트 단위로 같음 | 지킴. `pack_atlas`(Quickest, 56k) 920~1,130ms에서 500~800ms로. 데스크톱 안에서 패킹 구간 1,344~1,966ms에서 829~839ms로. 같은 뷰어로 만든 결과가 고정 사례 셋과 56k에서 `cmp`로 같음 |
| 고정 사례 셋의 화면 비교 항목(635개)과 정답 파일 그대로 | 지킴. 234, 230, 171개 모두 같음, 콘솔 로그 0. `golden.mjs --check` PASS, 정답 파일은 바뀐 것 없음 |

### 무엇이 시간을 썼나

먼저 RESULT-rust-6의 나눔대로 재었다. 브라우저 쪽은 `performance.mark`와 wasm 메서드마다 시간을 더하는 임시 계측 빌드로, wasm 쪽은 같은 일을 네이티브로 돌리는 임시 example로 잼(둘 다 커밋하지 않음).

| 구간(56k, 손대기 전, 네이티브 example) | 시간 |
|---|---|
| 묶은 데이터 읽기(`from_packed`). 그 안에서 구조 풀기 75ms, 엔진 만들기 114ms | 232ms |
| 첫 비교(`diff`) | 281ms |
| 비교의 합친 스냅샷 | 212ms |
| 커맨드 310개 모두의 도달 수(`stats`) | 138ms. 위쪽 64개만은 27ms |

이 밖에 브라우저 쪽에서 본 것: 구조 데이터를 JS의 DecompressionStream으로 풀었고(WebKit에서 느림), 첫 화면에 쓰지 않는 기준 스냅샷(`s:0`)을 시작할 때 만들었고, 커맨드 목록 310줄과 영향 목록 1,874줄을 첫 프레임에 다 그렸고, 첫 그리기 안에서 `document.fonts.ready`와 타임라인의 `scrollWidth`를 읽어 배치를 한 번 더 했다.

모두 페이지의 한 스레드에서 차례로 돌았다. wasm 엔진의 압축 풀기와 컴파일도 데이터를 다 읽은 뒤에야 시작함.

### 바꾼 것

#### 뷰어(`viewer/src`, `viewer/template.html`)

- 엔진을 일찍 준비함. 템플릿에서 `engine.js`를 `atlas-wasm` 뒤로 옮겨, `engine.js`가 실행될 때 바로 wasm을 풀고 컴파일함(`packedEngine`). 그동안 브라우저는 10MB 넘는 데이터 태그를 계속 읽음. http로 열 때는 전처럼 `dist/atlas.wasm`을 받음
- 구조 데이터는 wasm 안에서 품(`Session.fromPackedGz`). WebKit의 DecompressionStream이 느려서임. wasm 엔진 자체는 DecompressionStream에 한 번에 써서 품
- 도우미 워커. 같은 `engine.js`를 워커로 한 번 더 띄우고(파일 URL에서도 되도록 스크립트 본문을 Blob URL로), 컴파일된 모듈과 묶은 데이터를 넘김. 워커가 첫 비교의 JSON을 만드는 동안 페이지는 합친 스냅샷을 만들고 첫 화면이 물을 것(위쪽 커맨드의 도달 수, 첫 커맨드 요약, 최단 경로)을 미리 물음. 워커가 주는 것은 페이지 엔진이 주는 것과 같은 문자열이라 결과가 같음. 워커를 만들 수 없거나 실패하면 페이지가 전처럼 직접 계산함. 첫 비교 뒤에는 워커를 닫음
- 워커는 `engine.js`가 실행될 때 만듦. 워커가 뜨려면 페이지 스레드가 쉬어야 해서, 시작 함수 안에서 만들면 600ms 가까이 기다렸음
- 기준 스냅샷은 처음 읽을 때 만듦(`atlas.base`)
- 커맨드 목록은 위쪽 32개를 먼저 그리고, 한 프레임이 그려진 뒤마다 64개씩 더함. 도달 수도 그린 만큼만 물음(`cmdStats`). 영향 목록은 12줄 다음 100줄씩, 시험 목록은 100줄 다음 400줄씩(`app/later.ts`의 `progressive`). 다 그려진 화면은 전과 같음. 56k에서 목록이 다 차는 때는 Chromium에서 페이지 시작부터 1.98~2.29초, WebKit에서 첫 목록 뒤 1.2~1.4초
- 커맨드 요약을 스냅샷마다 기억함
- 강제 레이아웃을 없앰. `document.fonts.ready`와 타임라인 가운데 맞추기를 `requestAnimationFrame` 안에서 읽음

#### wasm 엔진(`crates/atlas-wasm`)

- `statsOf(key, places)`: 정한 커맨드들만의 도달 수. `stats`와 같은 계산을 시작점 목록만 바꿔 씀(64개씩 묶어 도는 각 시작점의 결과는 서로 무관함)
- `fromPackedGz`: gzip된 구조를 풀어 `fromPacked`로
- 요약은 함수를 id로 찾지 않고 노드 번호로 찾음(함수 노드 번호가 스냅샷 안의 순서이므로)
- 코드 본문의 레코드 순서표는 처음 쓸 때 만듦
- 시험 둘을 더함. `stats_of_any_commands_match_stats`(한 개, 거꾸로, 64개 넘는 목록이 `stats`와 같음, 범위 밖은 오류), `summary_counts_the_reached_functions_by_crate`(요약이 최단 경로에서 센 것과 같음)

#### wasm 빌드 설정(루트 `Cargo.toml`)

- `[profile.wasm]`은 크기 우선(`opt-level = "s"`) 그대로 두고, 시작할 때 시간을 쓰는 crate 다섯(miniz_oxide, atlas-model, atlas-engine, hashbrown, indexmap)만 `opt-level = 3`
- `atlas.wasm` 1,517,823바이트에서 1,605,978바이트로. 56k pack HTML은 11,305,230바이트에서 11,365,524바이트로
- 네이티브 node에서 묶은 데이터 읽기 364~416ms가 314~334ms로, Chromium 커맨드 목록 가운데 값이 1,300ms에서 1,265ms로(번갈아 4번씩, 부하 1.2~1.4). miniz_oxide 하나만으로도 압축 풀기가 약 90ms에서 약 55ms로 줆

#### 패킹(`crates/atlas-pack`, `crates/atlas-model`)

- 패킹을 구간별로 재 보니(56k, Quickest) 구조 인코딩 630~700ms가 가장 길고, 그 안은 열 쓰기(문자열 번호 매기기) 약 395ms, 나머지 JSON(아틀라스 복사 포함) 약 160ms, 코드 이어 붙이기와 문자열표 약 100ms. 코드 조각 gzip은 약 130ms, 구조 gzip 약 43ms, 엔진 gzip을 포함한 페이지 조립 약 43ms
- `atlas_model::packed`의 `encode`를 `structure`, `code`, `rest`, `structure_with`로 나눔. `encode`의 결과는 그대로이고 나머지는 더한 함수임. `structure_with`는 열을 다 쓴 뒤에 JSON 부분을 받으므로 부르는 쪽이 그 사이 다른 스레드에서 만들 수 있음
- `atlas-pack`은 코드 조각(256함수씩)을 스레드 여럿(`available_parallelism`)이 하나씩 가져가 이어 붙이고 gzip과 base64까지 함. 조각마다 따로 압축하므로 차례로 한 것과 바이트가 같음. 나머지 JSON과 엔진 gzip도 다른 스레드에서. 새 의존성은 없음(`std::thread::scope`)
- 구조 데이터를 다시 풀어 코드 길이를 얻던 확인 단계(약 70ms)는 함수 목록에서 바로 조각을 만들어 없앰
- 문자열 표를 미리 크게 잡는 것도 해 봤으나 차이가 없어 넣지 않음

### 측정

#### Chromium(headless, 1440x900), 56k pack HTML

방법: 페이지를 열고 `#catalog button.cmd`가 나올 때까지 5ms마다 보고(커맨드 목록), 두 프레임 뒤(그려짐). 이전 판(`base56.html`, 9단계 시작 커밋의 뷰어)과 새 판을 번갈아 6번씩.

| 때 | 부하 | 이전 판 커맨드 목록(ms) | 새 판 커맨드 목록(ms) | 새 판 그려짐(ms) |
|---|---|---|---|---|
| 17:26 | 1.9~2.1 | 2,806 2,364 2,243 2,223 2,187 2,232 | 1,274 1,377 1,293 1,287 1,251 1,237 | 1,382 1,431 1,349 1,353 1,301 1,287 |
| 17:24 | 2.8~3.1 | 3,699 4,140 2,595 2,597 2,156 2,197 | 2,216 2,259 1,473 1,215 1,232 1,333 | 2,331 2,351 1,525 1,307 1,278 1,398 |

17:24의 앞 두 번은 이전 판도 3.7~4.1초로 늦어, 그때 VM에 다른 일이 있었던 것으로 봄. 두 판 모두 콘솔 로그 0.

새 판의 시작 구간(임시 계측 빌드, 부하 1.6, 4번): wasm 컴파일 끝 136~138ms, 앱 스크립트 시작 326~331ms, 데이터 읽기 끝 797~850ms, 워커의 비교 끝 1,162~1,238ms, 첫 패널 그리기 끝 1,312~1,371ms, 두 프레임 뒤 1,424~1,466ms.

#### 데스크톱(WebKitGTK, Xvfb 1920x1200), 56k pack HTML

방법: `xvfb-run -a -s "-screen 0 1920x1200x24" dbus-run-session -- repo-atlas-desktop <파일>`, `REPO_ATLAS_PROBE`의 탐침이 커맨드 목록이 나온 뒤 두 프레임 뒤에 'catalog'를 찍음. 시간은 프로세스 시작부터. 이전 판은 9단계 시작 커밋에서 빌드한 데스크톱과 `base56.html`, 새 판은 이 묶음으로 빌드한 데스크톱(`cargo build --release --locked --manifest-path desktop/Cargo.toml`)과 새로 패킹한 페이지.

| 때 | 부하 | 이전 판(ms) | 새 판(ms) |
|---|---|---|---|
| 17:24 | 2.2~2.8 | 3,846 3,747 3,710 3,958 | 2,763 2,763 2,747 2,863 |
| 17:27 | 1.8~1.9 | 3,871 3,745 3,714 3,744 | 2,790 2,726 2,714 2,605 |
| 17:26 | 2.1 | 잼 안 함 | 3,111 2,950 |
| 17:31 | 2.0~2.3 | 잼 안 함 | 2,795 2,673 2,662 2,770 2,694 2,805 |

새 판의 구간(임시 계측 빌드, 부하 0.8~0.9): 페이지 받음 약 0.9초, wasm 컴파일 끝 388~399ms(페이지 기준), 데이터 읽기 끝 882~945ms, 첫 패널 그리기 끝 1,425~1,519ms, 첫 프레임 약 260ms, 두 번째 프레임 약 110ms.

#### 데스크톱 JSON 처음 열기(56k `synth3.json`)

| 때 | 부하 | 이전 판: json 읽음, 패킹 끝, catalog(ms) | 새 판: json 읽음, 패킹 끝, catalog(ms) |
|---|---|---|---|
| 17:26 | 1.6~2.0 | 1,020, 2,986, 7,323 | 1,002, 1,841, 4,701 |
| | | 1,101, 2,445, 6,042 | 1,073, 1,903, 4,224 |
| | | 1,002, 2,372, 5,876 | 1,036, 1,865, 4,354 |

패킹 구간(json 읽음부터 패킹 끝까지)이 1,344~1,966ms에서 829~839ms로 줆. JSON을 열 때 데스크톱이 만드는 페이지도 새 뷰어라 그 뒤 구간도 줆.

#### `pack_atlas`(Quickest, 56k), 같은 뷰어로 만든 이전 판과 새 판 example

| 때 | 부하 | 이전 판 5번(ms) | 새 판 5번(ms) |
|---|---|---|---|
| 17:14 | 1.9~2.3 | 1,040 986 1,040 1,045 939 | 612 622 616 554 599 |
| | | 1,120 998 1,023 1,052 1,069 | 711 594 613 563 503 |
| | | 1,125 1,100 1,075 981 1,025 | 796 725 741 578 675 |

#### `repo-atlas pack` 결과

- 9단계 시작 커밋의 `repo-atlas`와 새 `repo-atlas`로 같은 `viewer/template.html`(같은 `viewer/dist`)을 써서 strata, synth-small, extract-mini, synth3(56k)을 패킹하고 `cmp`로 비교함. 넷 모두 같음. Quickest로 만든 56k 페이지도 같음
- 데이터 부분(`atlas-data`, `atlas-code`)의 형식과 바이트는 그대로임. 페이지 전체는 뷰어가 바뀌어 달라짐. 템플릿에서 `engine.js`와 `atlas-wasm`의 차례가 바뀌었고 `engine.js`, `app.js`, `atlas.wasm`이 새것임. 페이지마다 자기 뷰어를 담으므로 이전에 만든 페이지는 그대로 열림
- 56k에서 `repo-atlas pack`(Smallest) 전체가 4.9초에서 3.2초로(한 번씩, 부하 3.5~4.3)

### 정답 파일과 화면

- `node scripts/golden.mjs --check` PASS. 정답 파일은 하나도 바뀌지 않음
- 화면 비교: 새 `repo-atlas`로 고정 사례 셋을 패킹해 7-3의 비교 항목을 headless Chromium에서 돌림. strata 234, synth-small 230, extract-mini 171개 모두 9단계 시작 때와 같음, 콘솔 로그 0
- http로 열 때(워커 없이 페이지가 직접 계산하는 길): strata를 `?data=`로 열어 같은 항목을 돌리고, 9단계 시작 커밋의 `viewer/`를 같은 방법으로 연 결과와 비교해 234개 모두 같음
- 56k: 목록이 다 찬 뒤 커맨드 310개, 영향 목록 1,874줄, 커맨드 목록 글자 수 14,429로 이전 판과 같음(Chromium, WebKit)

### 확인

- `bash scripts/check.sh` PASS. 다시 만든 `viewer/dist`를 함께 커밋함
- `bash scripts/check-desktop.sh` PASS(`desktop/`은 고치지 않았으나 `atlas-pack`을 씀)
- 잠금 파일은 바뀌지 않음. `lockage2.mjs`로 루트 146개, desktop 416개, `npmlockage.mjs`로 npm 110개 모두 2026-11-11 이전 판. 새 의존성 없음

### 확인하지 못한 것

- Firefox와 Safari는 열어 보지 않음. Chromium(headless)과 WebKitGTK(데스크톱, Xvfb)만 잼
- 데스크톱에서 화면 비교 항목 635개는 돌리지 않음. 56k 목록이 다 찬 뒤의 개수만 봄
- 워커를 만들 수 없는 브라우저는 따로 시험하지 않음. 같은 길(페이지가 직접 계산)을 http로 열어 확인함
- 부하가 0 가까운 때에는 재지 못함. VM을 다른 묶음과 같이 씀

### 남은 것

- 데스크톱은 3.0초에 여유가 적음(2.6~3.1초). WebKit에서 wasm 컴파일이 약 150ms(JSC가 미리 다 컴파일함), 묶은 데이터 읽기가 410~520ms, 합친 스냅샷이 약 300ms, 첫 프레임이 약 260ms. 데이터 읽기를 워커와 나누거나 합친 스냅샷을 워커에서 만들어 넘기면 더 줄 수 있음
- 패킹은 이제 열 쓰기(문자열 번호 매기기, 약 370ms)가 한 스레드에서 가장 김. 번호가 처음 나온 차례를 따라야 해서 그대로 나누기는 어려움
- 긴 목록은 첫 화면 뒤 몇 프레임에 걸쳐 참. 그동안 목록 아래쪽으로 바로 스크롤하면 빈 곳이 잠깐 보일 수 있음

## 9-2 실제 저장소 감시

계획: `docs/PLAN-rust-9.md` 2장. 공개 Rust 저장소 넷을 고정한 커밋에서 `repo-atlas build`로 돌리고, 수치를 기준 파일과 비교해 허용 범위를 넘으면 실패한다. `crates/`는 고치지 않았고 새 의존성도 없다(스크립트는 Node 내장 모듈만 씀).

### 기준

| 기준 | 결과 |
|---|---|
| 대상 셋 이상의 기준 수치 | 지킴. 넷(mdbook, rust-playground, tokio-console, rustypaste)을 이 VM에서 돌려 `watch/baseline.json`을 만듦 |
| 같은 커밋으로 다시 돌리면 통과 | 지킴. 새 작업 폴더와 빈 `CARGO_HOME`에서 처음부터 한 번, 받아 둔 작업 폴더에서 한 번. 두 번 모두 대상마다 항목 33~35개가 같고 종료 0 |
| 다른 커밋이면 실패 | 지킴. mdbook을 `4adc4b0`(2026-04-27)로 바꾸니 종료 1, 항목 36개 중 바뀜 10, 허용 1 |
| 바꾼 기준이면 실패 | 지킴. rustypaste 기준의 수치 넷과 커맨드 id 하나를 고치니 종료 1, 바뀜 4, 허용 1 |
| 저장소마다 시간 | 아래 "시간" |

### 바꾼 것

| 파일 | 내용 |
|---|---|
| `scripts/watch.mjs` | 대상마다 받기(`git fetch --depth 1`로 그 커밋만), `cargo fetch --locked`, `repo-atlas build --report`, `repo-atlas validate --format json`. 수치를 뽑아 기준과 비교하고 표를 보임. 종료 0, 1, 2 |
| `watch/targets.json` | 대상 넷(저장소 주소, 40자리 커밋, workspace 폴더, 보는 어댑터)과 허용 범위 |
| `watch/baseline.json` | 대상마다 기준 커밋, 기준을 만든 도구, 수치, 커맨드 id 목록 |
| `.github/workflows/watch.yml` | 월요일 04:23 UTC와 손으로 돌리기. `rustup toolchain install`(rust-toolchain.toml을 읽어 rust-analyzer까지 설치), release 빌드, 스크립트, 보고서 올리기 |
| `docs/BUILD-GUIDE.md` 7장 | 대상, 돌리는 법, 수치와 허용 범위 규칙, 결과 파일, 기준 고치는 법 |
| `README.md` | 명령 설명 한 줄, 폴더 표 두 줄 |

- 수치: 보고서의 파일, 함수, 엣지 종류별, 추론 엣지, 커맨드, 테스트, 진입 함수 없는 테스트, 요약 없음, 공통 유틸 수와 기준, 본문 없는 trait 선언, 어댑터 수치(라우트, gRPC 메서드, 서브커맨드, 내보내기, 메시지 타입 모름, 맞는 라우트 없는 요청, 인라인 핸들러), 목록 길이(읽지 못한 정의, 구문 분석 못 한 파일, 핸들러 후보, atlas.toml 시작 함수 없음). 보고서에 없는 커맨드 묶음별 수, 테스트 종류별 수, 조건이 붙은 엣지 수는 데이터 JSON에서 셈. 검사 오류와 경고 코드별 수는 `validate --format json`에서 셈. 커맨드 id 집합의 차이 수도 항목 하나로 둠
- 시간은 부하에 따라 바뀌므로 비교하지 않고 표에만 보임
- 허용 범위: 차이가 `abs` 이하이거나 기준값의 `rel` 배 이하이면 허용. 커맨드, 커맨드 묶음, 커맨드 id, 어댑터, 테스트, 검사 오류, 공통 유틸 기준은 0. 엣지는 3 또는 1%, 나머지는 2 또는 1%. 커밋이 고정이라 같은 도구면 수치가 그대로이고, 범위는 툴체인을 올릴 때의 작은 흔들림만 넘기려는 것
- 기준 커밋과 지금 커밋이 다르면 "커밋" 한 줄도 바뀜으로 셈
- 대상 코드가 이 저장소에 들어오지 않게: 작업 폴더(기본 `$XDG_CACHE_HOME/repo-atlas-watch`)나 결과 폴더가 저장소 안이면 시작하지 않음(종료 2). CI는 `RUNNER_TEMP` 아래에 받고, 대상 코드가 든 데이터 JSON은 올리지 않고 보고서와 명령 기록만 올림
- 대상 저장소는 이 저장소의 툴체인(`RUSTUP_TOOLCHAIN=1.99.1`)으로 색인함. tokio-console처럼 자기 `rust-toolchain.toml`이 있어도 다른 툴체인을 받지 않음
- `--commit 이름=sha`(이번만 다른 커밋), `--reuse`(결과 폴더에 같은 커밋의 결과가 있으면 비교만), `--only`, `--all`(같은 항목도 표에). `--update`와 `--commit`은 함께 쓰지 못하게 함(기준 커밋이 대상 목록과 어긋나지 않게)

### 대상과 기준 수치

커밋은 모두 2026-11-11 이전. 대상 저장소의 의존성은 그 저장소의 `Cargo.lock` 그대로다.

| 대상 | 커밋 | 함수 | 엣지(call, dyn, mw, spawn, chan, net) | 커맨드 | 테스트 | 보는 어댑터 |
|---|---|---|---|---|---|---|
| mdbook | `cca0f83` (2026-11-10) | 351 | 501, 54, 0, 1, 1, 0 | 11 (CLI 6, 실행 파일 5) | 307 | clap 빌더, axum 인라인 핸들러 2 |
| rust-playground (`ui`) | `6e39b19` (2026-10-28) | 165 | 131, 28, 16, 2, 0, 0 | 18 (HTTP 17, 실행 파일 1) | 2 | axum 라우트와 미들웨어 |
| tokio-console | `b59758e` (2026-08-07) | 590 | 685, 86, 0, 2, 0, 2 | 7 (gRPC 5, 실행 파일 2) | 25 | tonic 서비스 메서드, gRPC 클라이언트 `net` |
| rustypaste | `f7e20aa` (2026-11-09) | 62 | 81, 0, 18, 3, 0, 0 | 8 (HTTP 7, 실행 파일 1) | 70 | actix-web 속성 라우트와 미들웨어 |

- 넷 모두 검사 오류 0. 경고는 요약 없음이 대부분(mdbook 122, rust-playground 123, tokio-console 359, rustypaste 4)
- mdbook의 수치는 5단계(`bd27e12`, 함수 352, 호출 엣지 504, 테스트 310)와 조금 다름. 커밋이 다름(`bd27e12`는 2026-11-24 것이라 쓸 수 없어서 그 앞의 `cca0f83`을 고름)

### 확인

모두 2026-11-25, 이 VM(8코어)에서 다른 묶음 셋이 빌드하던 때. 부하는 `uptime`의 1분 평균.

| 순서 | 한 것 | 시각, 부하 | 결과 |
|---|---|---|---|
| 1 | 기준 만들기 `--update`. 저장소를 처음 받음, 대상의 `target/` 비어 있음, `~/.cargo`의 crate 캐시는 있음 | 16:26~16:30, 9.6~11.7 | 기준 수치 넷 |
| 2 | 같은 커밋, 새 작업 폴더와 빈 `CARGO_HOME`(crate 1.2GB를 새로 받음) | 16:30~16:33, 6.8~7.0 | 넷 모두 통과, 종료 0 |
| 3 | mdbook만 `--commit mdbook=4adc4b08…` | 16:33~16:36, 6.2~9.2 | 종료 1. 아래 표 |
| 4 | 고친 기준(`--baseline` 사본, `--reuse`, rustypaste와 tokio-console) | 16:36, 6 안팎 | 종료 1. tokio-console은 통과, rustypaste 바뀜 4, 허용 1 |
| 5 | 없는 커밋(`--commit rustypaste=000…1`) | 16:36 | 종료 2. "git fetch 실패 (종료 128) … not our ref" |
| 6 | 작업 폴더를 이 저장소 안으로(`--work <저장소>/tmpwork`) | 16:36 | 종료 2, 아무것도 받지 않음 |
| 7 | 같은 커밋, 1의 작업 폴더(받아 둔 저장소와 `target/`) | 16:40~16:42, 6.6~4.3 | 넷 모두 통과, 종료 0 |

3의 표(스크립트 출력 그대로):

```
== mdbook  4adc4b08ba0a (2026-04-27)  Add a test for global keypress with ACE editor focused
항목                          키                                            기준          지금  차이       허용  판정
----------------------------  ------------------------------------  ------------  ------------  ----  ---------  ----
커밋                          commit                                cca0f83415e7  4adc4b08ba0a     -          0  바뀜
조건이 붙은 엣지              condEdges                                      191           182    -9  2 또는 1%  바뀜
엣지 call                     edges.call                                     501           486   -15  3 또는 1%  바뀜
파일                          files                                           85            83    -2  2 또는 1%  허용
함수                          functions                                      351           338   -13  2 또는 1%  바뀜
공통 유틸 기준(호출 지점)     hubThreshold                                    20            17    -3          0  바뀜
요약 없음                     summaryMissing                                 122           119    -3  2 또는 1%  바뀜
테스트 종류 단위              testKinds.단위                                 182           153   -29          0  바뀜
테스트 종류 통합              testKinds.통합                                 125           110   -15          0  바뀜
테스트                        tests                                          307           263   -44          0  바뀜
검사 경고 fn_summary_missing  validate.warnings.fn_summary_missing           122           119    -3  2 또는 1%  바뀜
항목 36개 중 바뀜 10, 허용 1
```

4에서 고친 것: 함수 62→70, 엣지 call 81→83, 커맨드 묶음 HTTP API 7→8, 커맨드 8→9, 커맨드 id에 없는 `GET /upload`를 더함. 표에는 함수, 커맨드, 커맨드 묶음, 커맨드 id가 바뀜으로, 엣지 call(차이 2, 허용 3)이 허용으로 나오고, 아래에 "없어진 커맨드: GET /upload"가 나옴.

- `scripts/check.sh` PASS(16:37~16:40). 스크립트는 `crates/`와 뷰어를 건드리지 않아 `viewer/dist`, 정답 파일, 화면 비교 항목은 그대로
- 워크플로 파일은 Python `yaml`로 읽어 구조만 확인함

### 시간

`받기`는 fetch와 checkout, `의존성`은 `cargo fetch --locked`, `색인`과 `추출`은 `repo-atlas build`가 찍은 값. 색인에는 rust-analyzer가 빌드 스크립트와 proc-macro를 빌드하는 시간이 들어 있다. 단위는 초.

| 대상 | 1: 처음(받기, 의존성, 색인, 추출) | 2: 빈 CARGO_HOME | 7: 받아 둔 상태 |
|---|---|---|---|
| mdbook | 1.0, 1.1, 73.4, 0.2 | 0.9, 4.5, 29.8, 0.1 | 0.4, 0.3, 17.2, 0.1 |
| rust-playground | 0.8, 2.8, 74.6, 0.1 | 0.8, 3.4, 58.7, 0.0 | 0.2, 0.3, 31.6, 0.0 |
| tokio-console | 1.1, 3.2, 29.0, 0.1 | 0.8, 4.8, 25.5, 0.1 | 0.3, 0.2, 16.1, 0.1 |
| rustypaste | 0.5, 2.4, 46.1, 0.1 | 0.6, 4.0, 33.3, 0.1 | 0.1, 0.2, 15.8, 0.0 |
| 넷 합계(스크립트 전체) | 약 4분 | 2분 48초 | 1분 23초 |

- 1과 2의 색인 차이는 대부분 부하 차이(1은 다른 묶음의 빌드와 겹침)로 보임. 같은 조건으로 되풀이해 재지는 않았음
- 메모리: 1에서 mdbook 하나만 돌린 스크립트 전체의 최대 메모리 1.83GB(`/usr/bin/time -v`, rust-analyzer). 대상별로 따로 재지 않음
- 디스크: 대상마다 저장소와 `target/`이 357~625MB, 빈 `CARGO_HOME`에 받은 crate 1.2GB

### 정답 파일

바뀐 정답 파일과 화면 비교 항목 없음.

### 시험하지 못한 것과 남은 것

- GitHub Actions에서 돌려 보지 않음(push하지 않음). 러너의 시간, `rustup toolchain install --no-self-update`가 러너의 rustup에서 도는지, 러너 기본 Node(이 VM은 Node 24로만 돌림)는 확인하지 못함
- 커밋을 옮긴 시험은 앞 커밋 하나(mdbook)만 함. 뒤 커밋으로 옮기는 것은 같은 코드 경로라 따로 돌리지 않음
- 추출기에서 본 것(이 묶음에서 고치지 않음): tokio-console의 `match args.subcmd { Some(config::OptionalCmd::GenConfig) => { … } }`는 clap derive 분기로 잡히지 않고 인라인 핸들러로도 보고되지 않음. rustypaste는 `adapters.routes` 11인데 HTTP 커맨드는 7. 차이의 원인은 보지 않음
- 추출기를 일부러 바꾸는 묶음(9-3 등)을 main에 옮긴 뒤에는 `node scripts/watch.mjs --update`로 기준을 다시 쓰고 바뀐 수치의 이유를 적어야 함

## 9-3 추출 보강: 주기 작업과 tonic 스트리밍 RPC

계획: `docs/PLAN-rust-9.md` 2장 9-3. 고친 곳은 `crates/atlas-extract`(`adapters.rs`, `syntax.rs`, `lib.rs`, 시험), `fixtures/extract-svc`, 다른 crate 시험 파일의 고정 사례 목록이다. 측정은 2026-11-25, 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음 셋이 같은 VM에서 빌드하던 때라 부하 평균이 6~16이었고, 표마다 적음.

### 기준

| 기준 | 결과 |
|---|---|
| extract-svc에서 새 커맨드가 손으로 쓴 정답과 같음 | 지킴. 커맨드 13개에서 19개로. gRPC 스트리밍 2(클라이언트, 양방향), 주기 작업 4. `tests/svc.rs`의 기대값과 같음 |
| 다른 고정 사례(strata, synth-small, extract-mini)의 정답 파일 그대로 | 지킴. `golden` example로 다시 써도 세 폴더는 바뀐 바이트 없음. 세 고정 사례를 바꾸기 전과 뒤 바이너리로 `repo-atlas pack` 한 HTML도 바이트 단위로 같음 |
| mdBook 추출 결과 그대로 | 지킴. `mdbook.scip`으로 `repo-atlas build`한 데이터가 바꾸기 전(272ec77)과 바이트 단위로 같음. `--report` JSON에는 `"timers": 0` 한 줄이 더해짐 |
| extract-svc의 바뀐 정답 파일은 이유를 씀 | 아래 "정답 파일과 화면 파일" |
| 다른 crate의 고정 사례 목록에 extract-svc를 넣고 `check.sh` 통과 | 지킴. 엔진, 모델, wasm 배치, 터미널 화면 시험에 넣음. 터미널 화면 파일 13개를 새로 만들어 읽어 봄 |

### 바뀐 것

#### 주기 작업 (내부 트리거)

- spawn 호출(`tokio::spawn`, `std::thread::spawn`, `actix_web::rt::spawn` 등 기존 spawn 어댑터가 보는 것)의 인자에서 참조하는 함수마다, 그 함수 자신의 `loop`나 `while` 안에 타이머 대기가 있으면 커맨드로 만듦
  - 타이머 대기: tokio `Interval::tick`, `sleep`(tokio `time`, std `thread`, async-std `task`). SCIP 심볼로 가림. `actix_web::rt::time::interval`처럼 다시 내보낸 것도 심볼이 tokio라 같이 잡힘
  - 같은 루프가 채널에서 받기도 하면(`recv`) 메시지를 기다리는 루프(디바운스)로 보고 뺌
  - 루프가 그 함수 안에 있는지는 루프를 감싼 가장 안쪽 함수로 판단함. 안에 정의한 다른 함수의 루프는 세지 않음
- 커맨드 모양: id `TIMER <함수 id>`, group `내부 트리거`, verb `TIMER`, root는 루프 함수, reg는 spawn을 쓴 줄, desc는 함수 문서 주석의 첫 문장
- 라벨: 함수 이름 뒤에 주기. strata의 손으로 쓴 커맨드(`compaction_timer (10분)`)와 같은 꼴
  - 주기는 `interval(…)`(`interval_at`이면 둘째 인자)나 `sleep(…)`의 인자가 리터럴로 쓴 `Duration`일 때만 읽음: `from_secs`, `from_millis`, `from_mins`, `from_hours`, `Duration::new(초, 나노초)`. 숫자는 정수 리터럴과 그 곱이나 합(`10 * 60`)
  - 단위는 나누어떨어지는 가장 큰 것: 600초는 `10분`, 90초는 `90초`, 500ms는 `500ms`
  - 상수(`LOW_STOCK_EVERY`)처럼 리터럴이 아니면 주기 없이 함수 이름만
- 같은 함수를 여러 번 spawn하면 처음 것 하나만 커맨드가 됨
- spawn한 클로저 안에 직접 쓴 타이머 루프는 시작할 함수가 없어 커맨드로 만들지 않고 보고서 `inlineHandlers`에 `TIMER 파일:줄`로 남김
- 보고서 `adapters.timers`(주기 작업 수) 추가
- `syntax.rs`: `loop`와 `while` 식의 범위(`while`은 조건 포함), 리터럴 `Duration`의 범위와 길이를 모음
- 커맨드 순서는 HTTP, gRPC, CLI, FFI 다음, 실행 파일 앞

#### tonic 스트리밍 RPC

- 추출 규칙은 고치지 않음. 8-3의 규칙(`*_server` trait 구현 메서드의 시그니처에 `tonic::Request`가 있으면 gRPC 커맨드)이 클라이언트 스트리밍과 양방향 메서드(`Request<Streaming<T>>`)에도 맞음. 연관 타입(`type TrackStream`)은 메서드가 아니라 커맨드가 되지 않음
- 클라이언트 쪽 스트리밍 메서드(`restock(impl IntoStreamingRequest<…>)`, `track`, `watch_stock`)도 `XClient`의 메서드 호출이라 기존 규칙으로 `net` 엣지가 생김
- 확인 방법: 고정 사례를 늘린 뒤 이 묶음의 코드를 넣기 전 추출로 데이터를 만들었을 때 이미 gRPC 커맨드 5개와 `net` 엣지 5개가 나왔음. 그 결과를 시험의 기대값으로 고정함

#### 고정 사례 `fixtures/extract-svc`

- `inventory.proto`에 `Restock(stream ReserveRequest) returns (ReserveReply)`(클라이언트 스트리밍), `Track(stream StockRequest) returns (stream StockReply)`(양방향)를 더함. 메시지는 기존 것을 다시 씀
- `inventory.rs`는 8-3처럼 tonic-build 0.14.9 manual builder(protoc가 필요 없음)로 다시 만듦. 작업 폴더의 작은 프로그램에서 메서드 다섯을 `build_transport(false)`로 넣음. 같은 프로그램으로 메서드 셋만 넣은 출력이 커밋된 파일(맨 위 `@generated` 줄 뺀 것)과 같은 것을 먼저 확인함. 이 프로그램은 커밋하지 않음
- `svc-grpc`: `restock`, `track` 구현. `main`이 `report_stock`(`tokio::time::interval(Duration::from_secs(600))`)과 `warn_low_stock`(`tokio::time::sleep(LOW_STOCK_EVERY)`)을 `tokio::spawn`. 응답 스트림 타입을 `Replies` 별칭 하나로 묶음
- `svc-web`: `main`이 `log_uptime`(`std::thread::sleep(Duration::from_secs(30))`)을 `std::thread::spawn`의 클로저로, `follow_window`(`actix_web::rt::time::interval(Duration::from_secs(300))`)를 `actix_web::rt::spawn`으로 띄움. 클라이언트 호출 `send_restock`(클라이언트 스트리밍, `admin::restock`이 부름), `track`(양방향), `first_count`(서버 스트리밍, 둘 다 `follow_window`가 부름)
- `svc-core`: `Stock::add`, `Stock::total`
- 고정 사례의 tokio 기능에 `time`을 더함. 새 crate는 없고 `Cargo.lock`은 그대로(`cargo check --all-targets --locked` 경고 0, `lockage2.mjs` 145개 중 0개)
- `cargo run -p atlas-extract --example svc-index`로 `index.scip`, `workspace.json`, `atlas-data.json`을 다시 만듦. 두 번 만들어 sha256이 같음. 홈 경로 검사 통과

#### 다른 crate의 고정 사례 목록

| 파일 | 넣은 곳 |
|---|---|
| `crates/atlas-engine/tests/graph.rs` | 시험 넷 모두(역방향 탐색 셋과 `shared_ids_give_the_same_graph`) |
| `crates/atlas-model/tests/packed.rs` | `FIXTURES` |
| `crates/atlas-model/tests/normalize_reference.rs` | 본문 해시 대조 목록 |
| `crates/atlas-wasm/tests/layout.rs` | `FIXTURES` |
| `crates/atlas-tui/tests/screens.rs` | `extract_svc` 시험과 화면 파일 `tests/screens/extract-svc/` 13개 |

- `atlas-engine/tests/golden.rs`와 `scripts/golden.mjs`는 폴더를 찾아 이미 포함함. 고치지 않음
- README의 `atlas-extract`, `fixtures/extract-svc` 줄에 스트리밍과 주기 작업을 적음

### 확인

- `tests/svc.rs`의 기대값은 고정 사례 소스를 읽고 손으로 적음

| 커맨드 | root | reg | 근거 |
|---|---|---|---|
| `gRPC Inventory.Restock` | `svc_grpc::<InventoryService as Inventory>::restock` | svc-grpc main.rs:44 | `Request<Streaming<ReserveRequest>>`를 받는 impl 메서드 이름 줄 |
| `gRPC Inventory.Track` | `…::track` | main.rs:56 | 같음, 응답은 `Self::TrackStream` |
| `TIMER svc_grpc::report_stock`, 라벨 `report_stock (10분)` | `svc_grpc::report_stock` | main.rs:74 | 74줄 `tokio::spawn(report_stock(…))`, 85줄 `interval(Duration::from_secs(600))`, 86~87줄 `loop` 안 `tick` |
| `TIMER svc_grpc::warn_low_stock`, 라벨 `warn_low_stock` | `svc_grpc::warn_low_stock` | main.rs:75 | 97줄 `sleep(LOW_STOCK_EVERY)`. 상수라 주기 없음 |
| `TIMER svc_web::log_uptime`, 라벨 `log_uptime (30초)` | `svc_web::log_uptime` | svc-web main.rs:20 | 20줄 `std::thread::spawn(move \|\| log_uptime(started))`, 164줄 `std::thread::sleep(Duration::from_secs(30))` |
| `TIMER svc_web::follow_window`, 라벨 `follow_window (5분)` | `svc_web::follow_window` | main.rs:21 | 21줄 `actix_web::rt::spawn`, 154줄 `interval(Duration::from_secs(300))` |

- 기존 커맨드 13개는 그대로이고, 소스에 줄을 더한 만큼 `reg` 줄만 바뀜(예: `GET /health` 22줄에서 29줄, `bin:svc-grpc` 45줄에서 70줄)
- 엣지: `call` 23, `spawn` 4(`main`에서 타이머 넷), `mw` 2, `net` 5. 새 `net`은 `first_count` → `watch_stock`(서버 스트리밍), `send_restock` → `restock`(클라이언트 스트리밍), `track` → `track`(양방향). 모두 `conf: inferred`, `via` `gRPC Inventory.<메서드> ⇢`
- 함수 34개(23개에서 11개 늘어남), 테스트 1. 스트리밍 메서드 둘은 async_trait 범위를 좁혀 각자 8줄
- 검사 오류 0, 경고는 `fn_summary_missing` 11개뿐. 새 함수가 모두 커맨드에서 닿음
- 보고서: `routes` 8, `rpcs` 5, `timers` 4, `inlineHandlers`와 `unmatchedRequests`는 빔
- `repo-atlas build fixtures/extract-svc --scip …`로 만든 데이터도 repo와 commit을 빼면 커밋한 `atlas-data.json`과 같음
- 단위 시험: `syntax.rs` `loops_and_literal_durations`(`loop`와 `while`의 범위, `10 * 60`, `from_millis`, `Duration::new(2, 0)`은 읽고 상수, `from_secs_f64`는 읽지 않음), `adapters.rs` `periods`(10분, 30초, 90초, 2시간, 1일, 500ms)
- mdBook: `repo-atlas build`를 272ec77 release 바이너리와 바꾼 뒤 바이너리로 번갈아 3번씩 돌려 데이터가 바이트 단위로 같음. mdBook에는 `sleep`을 쓰는 루프가 둘(`watch/poller.rs`, `watch/native.rs`) 있지만 spawn한 함수가 아니어서 커맨드가 되지 않음. `native.rs`의 루프는 채널 `recv` 뒤 50ms를 쉬는 디바운스라, spawn했더라도 채널 규칙으로 빠짐
- 웹 화면: 세 고정 사례의 pack HTML이 바꾸기 전과 바이트 단위로 같고 `viewer/dist`도 그대로라 비교 항목(635개)은 다시 돌리지 않음. extract-svc pack HTML은 `screencmp.mjs run`으로 한 번 열어 커맨드 목록에 `내부 트리거 4`와 라벨 넷이 보이는 것을 확인함(항목 220개, 기준 파일은 없음)
- `scripts/check.sh` PASS. `viewer/dist`는 바뀌지 않음(atlas-wasm이 atlas-extract를 쓰지 않음)

### 측정

| 항목 | 값 | 부하 평균 |
|---|---|---|
| `svc-index` example 전체(색인, 추출, 쓰기) | 28.6초, 50.7초 | 11.3, 9.0~16.3 |
| 그중 `rust-analyzer scip` | 7.4초, 11.9초, 43.5초 | 9~16 |
| 고정 사례 `cargo check --all-targets --locked`(대상 폴더가 빈 상태) | 35.8초 | 11.3 |
| `index.scip` | 198,728 B에서 299,118 B | |
| `atlas-data.json` | 18,289 B에서 29,362 B | |
| `repo-atlas build` 고정 사례(release, 3회) | 0.31, 0.31, 0.32초 | 9~16 |
| `repo-atlas build` mdBook(release, 3회씩 번갈아) | 전 0.26, 0.17, 0.17초. 뒤 0.19, 0.17, 0.18초 | 8.5~9.0 |
| 같은 실행의 최대 메모리 | 전 24.7~24.8 MB, 뒤 25.6~25.8 MB | |
| `scripts/check.sh`(빌드 캐시 있음) | 149초 | 7.2~10.1 |

- `index.scip`이 커진 것은 대부분 생성 코드(`inventory.rs`, 429줄에서 583줄)의 색인
- mdBook의 시간 차는 잡음과 구분하지 못함. 메모리는 뒤 판이 0.8~1.0 MB 많음. syn으로 모으는 루프와 `Duration` 목록, 늘어난 코드 크기 가운데 무엇 때문인지는 가리지 않음

### 정답 파일과 화면 파일

- `fixtures/extract-svc/golden/snapshots.json`: 함수 11, 엣지 17, 커맨드 6이 더해지고, 커맨드마다 최단 경로와 함수마다 촌수(`kinship`)가 늘어남. 바뀐 것은 모두 고정 사례 소스를 늘린 결과
  - 새 커맨드 6개의 최단 경로가 생김. 예: `TIMER svc_web::follow_window`에서 `track`(2), `InventoryService::track`(3, 간접 1), `Stock::units`(5, 간접 1)
  - 기존 커맨드에도 새 경로가 생김: `POST /api/admin/stock`은 `admin::restock`이 `send_restock`을 부르게 되어 `send_restock`, `inventory`, `InventoryService::restock`(간접 1), `Stock::add`에 닿음. `bin:svc-grpc`, `bin:svc-web`은 spawn 엣지로 타이머 함수와 그 뒤에 닿음
  - 기존에 있던 최단 경로와 촌수 항목은 하나도 바뀌거나 빠지지 않음(바꾸기 전 파일의 항목이 모두 새 파일에 그대로 있는지 스크립트로 확인함). 더해지기만 함
  - spawn 엣지에는 `via`가 없어서 실행 파일 커맨드의 간접 경계 이름이 빈 글자(`""`)로 나옴. extract-mini의 spawn 엣지와 같은 엔진 동작이고 이 묶음에서 바꾸지 않음
- `golden/search.json`
  - `reserve stock`: 결과는 점수가 같으면 함수 순서로 놓이고 6개에서 잘림. 새 `svc_core::Stock::add`, `Stock::total`은 svc-core 함수라 svc-grpc의 `get_stock`, `watch_stock`보다 앞 순서임. 그래서 점수 1인 끝 두 자리가 바뀜. 점수 2인 위 둘은 그대로
  - `Inventory`: 같은 trait 구현인 `restock`, `track`이 더해짐
  - `staff`, 한국어 질문 셋은 그대로
- `golden/diffs.json`은 커밋이 하나라 그대로 빈 배열
- 터미널 화면 `crates/atlas-tui/tests/screens/extract-svc/` 13개(새 파일): 다른 고정 사례와 같은 키 목록. 머리줄 함수 34, 커맨드 19, 목록의 묶음 `HTTP API 8`, `gRPC 5`, `내부 트리거 4`, 라벨(`TIMER report_stock (10분)` 등)과 설명, 첫 커맨드 `POST /api/orders`(atlas.toml의 `start`)의 호출 트리, gRPC 메서드의 간접 호출자(`stock_of`)를 읽어 소스와 맞는 것을 확인함
- strata, synth-small, extract-mini의 정답 파일과 화면 파일은 바뀌지 않음

### 남은 것

- `docs/BUILD-GUIDE.md` 2장의 "아직 없는 것: 내부 트리거"는 이 묶음의 범위(9-2가 고치는 문서) 밖이라 고치지 않음. 합칠 때 주기 작업과 스트리밍을 적어야 함
- 시험하지 않은 것
  - 실제 저장소의 주기 작업. mdBook에는 spawn한 타이머 루프가 없어 결과가 그대로인 것만 확인함
  - async-std `task::sleep`, `interval_at`, `from_mins`와 `from_hours`를 쓴 색인(문법 시험만 있음)
  - spawn한 클로저 안 루프(보고서에만 남김), 채널을 받는 루프를 빼는 규칙의 색인 시험
  - `tokio::select!` 같은 매크로 안의 `tick`이나 `sleep`. SCIP 참조로는 잡힐 수 있지만 syn이 매크로 안을 읽지 않아 주기는 비게 됨
  - 한 서비스 trait의 구현이 여럿인 경우, `include_proto!`로 OUT_DIR의 생성 코드를 쓰는 경우(8-3에서 남긴 것 그대로)
- 다루지 않는 것: 상수나 설정값으로 정한 주기(라벨에 주기 없음), `tokio_stream::wrappers::IntervalStream`, `tokio-cron-scheduler` 같은 스케줄러 crate, spawn하지 않고 `main`에서 바로 도는 루프
- `atlas-cli`의 build 시험 목록에는 extract-svc를 넣지 않음(이 묶음의 범위가 아님)

## 9-4 앱 다듬기 결과

계획: `docs/PLAN-rust-9.md`의 9-4. 고친 곳은 `crates/atlas-tui`, `desktop/`, README의 터미널과 데스크톱 줄. 측정은 모두 2026-11-25에 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음 셋이 같은 VM에서 빌드하던 때라 부하 평균이 2~10으로 오르내렸고, 표마다 부하를 적음.

### 기준

| 기준 | 결과 |
|---|---|
| 56k에서 `[`를 연달아 세 번 눌러도 마지막 결과가 한 번 바꿀 때 시간의 1.2배 안 | 지킴. 실행 셋의 중앙값이 `[` 한 번의 0.89~1.03배, 같은 구간으로 한 번에 바꾼 것의 1.02~1.04배(부하 2.2~4.9). 바꾸기 전에는 같은 실행에서 2.06~2.24배 |
| 계산 중 옮긴 커서가 결과가 와도 그대로 | 지킴. 커맨드 목록, 트리, 함수 칸, 영향 범위. 시험과 56k, 실제 터미널(tmux)에서 확인 |
| 화면 정답 파일 그대로, `tests/compare.rs` 그대로 | 지킴. 두 파일 모두 바꾸지 않았고 통과 |
| 데스크톱 메뉴로 다른 파일을 열고 최근 파일이 남음(Xvfb) | 지킴. Ctrl+O, 경로 입력, Ctrl+R, 최근 파일 메뉴, Ctrl+Q를 xdotool 키로 확인 |
| 캐시가 정한 크기를 넘지 않음 | 지킴. 작은 파일 20개로 페이지 수 제한, 바이트 제한, 쓴 순서, 키가 달라진 페이지 지우기를 확인 |
| `desktop/Cargo.lock`에 2026-11-11 뒤 판 없음, `--locked`, `check-desktop.sh` PASS | 지킴. 잠금 파일은 바꾸지 않음(416개, `lockage2.mjs` 결과 0개). 루트 `Cargo.lock`도 그대로(146개, 0개) |

### 터미널: 구간 계산 멈추기

#### 바꾼 것

- `compute_until(engine, req, stop)`(새 공개 함수): 8-4의 `compute`를 단계로 나누고 단계 사이마다 `stop()`을 물음. 단계는 합친 스냅샷, 비교, 커맨드 목록 수치, 검색 색인, crate 번호, 최단 경로. `stop()`이 참이면 만든 것을 그 스레드에서 버리고 `None`. 단계 안에서는 멈추지 않음. `compute`는 `stop`이 늘 거짓인 경우
- 작업 스레드(`worker`)는 이제 요청을 나눠 주는 일만 함. 요청이 오면 가장 새 요청 번호를 `AtomicU64`에 적고, 그 요청의 계산을 새 스레드에서 바로 시작함. 앞 요청의 스레드는 다음 단계 경계에서 번호가 다른 것을 보고 멈춤. 결과는 끝낸 뒤에도 번호가 같을 때만 보냄
- 앞 비교를 해제하는 일(`Job::Free`)도 따로 스레드를 둠. 나눠 주는 스레드가 해제에 수십 ms 묶여 새 요청을 늦게 시작하지 않게 하려는 것
- 앱 쪽에서 번호가 다른 결과를 받으면 그 비교를 작업 스레드로 돌려보내 해제함(전에는 앱 스레드에서 버림)
- 앱이 끝나 요청 채널이 닫히면 번호를 최댓값으로 바꿔, 아직 돌던 계산도 다음 단계에서 멈춤. `thread::scope`가 끝을 덜 기다림
- 엔진(`atlas-engine`)은 바꾸지 않음

#### 계산 중 옮긴 커서

- 구간을 처음 바꿀 때(이미 기다리는 계산이 없을 때) 커서 자리를 적어 둠: 커맨드 목록 커서의 커맨드, 고른 커맨드, 트리 커서의 행 키, 손으로 열고 닫은 행, 살펴보는 함수, 함수 칸 커서, 영향 범위 커서
- 결과를 넣을 때(`apply`) 먼저 8-4와 같은 일을 함(고른 커맨드와 함수를 지켜 트리를 다시 만들고 함수까지 최단 경로를 엶). 그다음 적어 둔 것과 지금이 다른 칸만 사용자가 옮긴 것으로 보고 되돌림
  - 커맨드 목록: 같은 커맨드 id가 새 목록에 있으면 그 자리
  - 트리: 커서 행을 행 번호 대신 손잡이 함수부터의 함수 id 경로(같은 함수를 부르는 엣지가 여럿이면 몇 번째인지까지)로 바꿔 두고, 새 스냅샷에서 같은 경로를 찾아 엶. 손으로 열고 닫은 행도 같은 방법으로 옮김. 경로가 없거나 5000행 제한에 걸리면 8-4처럼 함수까지 최단 경로
  - 함수 칸, 영향 범위: 링크를 번호 대신 이어지는 곳(커맨드 id, 함수 id, 커맨드와 함수 쌍)과 같은 링크 가운데 몇 번째인지로 찾음. 없으면 맨 위
  - 고른 커맨드나 함수가 새 스냅샷에 없으면 8-4와 같음
- 옮기지 않은 칸은 8-4와 같은 규칙이라, 그 자리 계산(작업 스레드 없음)과 키를 기다리지 않는 경우의 화면이 그대로임. 화면 정답 파일이 바뀌지 않은 이유

#### 확인

- 화면 정답 파일(`crates/atlas-tui/tests/screens/`)과 `tests/compare.rs`는 바꾸지 않았고 통과. 화면 시험은 8-4처럼 그 자리 계산과 작업 스레드 두 길로 돌림
- 새 시험(`tests/screens.rs`)
  - `moves_while_computing`: synth-small과 strata에서 `[`를 누른 뒤 결과 전에 커맨드 목록, 트리(`t`로 바꾸고 행 하나를 손으로 엶), 함수 칸 커서를 옮기고 결과를 넣으면 네 값(목록 커맨드, 트리 행 함수, 살펴보는 함수, 함수 칸 링크)이 그대로임. 영향 범위는 시작을 두 커밋 앞으로 넓혀(`r up up b`) 두 비교에 다 있는 링크로 옮겨 확인. 옮기지 않으면 그 자리 계산과 같은 커서와 화면
  - `newer_request_stops_older`: `stop`이 n번째에 참이면 n단계 뒤에 멈춤(단계 다섯 모두). 작업 스레드에 `[` 세 번을 보내면 결과는 셋째 요청 하나만 오고, 화면은 그 자리 계산으로 `[` 세 번 누른 것과 같음
- 실제 터미널: tmux(200x50)에서 `repo-atlas tui synth3.json`. `[` 세 번과 아래 화살표 세 번을 한 번에 보내고 150ms 뒤 머리줄에 "계산 중 10b7ab1..10b99a0…", 3초 뒤 비교가 합성 커밋 96(세 커밋 앞)으로 바뀌고 커맨드 목록 커서는 세 줄 아래(`GET /v1/synth/9`)에 남음. 8-4 코드는 이 자리에서 커서가 고른 커맨드로 돌아갔음. `q`로 끝남(부하 3.0)
- `scripts/check.sh` PASS

#### 56k 시간 (`cargo run --release -p atlas-tui --example timing -- synth3.json`, 200x50)

`timing` example에 더한 것:

- 같은 비교(커밋 h0와 그 앞)에서 시작하는 회차 다섯(`ROUNDS`로 바꿈): `[` 한 번, 히스토리 Enter로 `[` 세 번이 끝나는 구간에 바로 가기(같은 구간의 한 번 바꾸기), `[` 세 번 한꺼번에, `[` 세 번 150ms 간격. 시간은 구간을 바꾼 첫 키부터 결과를 넣고 그릴 때까지, 간격을 둔 것은 마지막 키부터도 잼
- 한 번의 계산을 단계별로 잰 시간(`compute_until`의 `stop`이 불릴 때 시각을 적음)
- 계산 중 커맨드 목록, 트리, 함수 칸 커서를 옮기고 결과 뒤 그대로인지

바꾸기 전(272ec77을 `git archive`로 풀어 만든 example)과 바꾼 뒤를 번갈아 세 번씩 돌림. 16:47~16:51, 부하 2.2~4.9.

| 회 | 전: `[` 한 번 | 전: `[` 세 번 | 전: 배 | 후: `[` 한 번 | 후: `[` 세 번 | 후: 배 |
|---|---|---|---|---|---|---|
| 1 | 671ms | 1,385ms | 2.06 | 711ms | 799ms | 1.12 |
| 2 | 1,109ms | 2,348ms | 2.12 | 1,096ms | 1,310ms | 1.20 |
| 3 | 672ms | 1,507ms | 2.24 | 762ms | 854ms | 1.12 |

위 표는 example의 원래 키 목록 안의 줄(`commit: previous ([)`, `[ [ [ at once`)이고, 두 줄은 시작하는 구간이 달라 계산량이 같지 않음. 그래서 같은 자리에서 시작하는 회차를 따로 둠(바꾼 뒤만 있음).

| 실행 | `[` 한 번 | 같은 구간으로 한 번 | `[` 세 번 한꺼번에 | `[` 대비 | 한 번 바꾸기 대비 | 150ms 간격, 마지막 키부터 |
|---|---|---|---|---|---|---|
| 1 (부하 4.9→3.2) | 786ms | 774ms | 807ms | 1.03 | 1.04 | 783ms |
| 2 (부하 3.2) | 865ms | 753ms | 768ms | 0.89 | 1.02 | 787ms |
| 3 (부하 3.2→2.2) | 832ms | 805ms | 827ms | 0.99 | 1.03 | 791ms |

- 값은 회차 다섯의 중앙값. 회차 15개 가운데 14개는 세 번 누르기가 같은 구간 한 번 바꾸기의 0.94~1.14배. 나머지 하나는 1.31배(실행 2의 둘째 회, 같은 회의 `[` 한 번이 1,356ms로 부하가 튄 때)
- 150ms 간격으로 누르면 마지막 키부터 결과까지가 한 번 바꿀 때와 같음. 앞 계산이 끝나기를 기다리지 않음
- 앞서 부하 6~9에서 돈 실행 셋의 중앙값: `[` 대비 0.79, 1.18, 1.01배, 한 번 바꾸기 대비 1.09, 1.15, 0.91배

단계별 시간(위 실행 셋에서 세 번씩, 9회):

| 단계 | 시간 |
|---|---|
| 합친 스냅샷(`merged`) | 211~358ms |
| 비교(`diff`) | 264~491ms |
| 커맨드 목록 수치 | 140~357ms |
| 검색 색인 | 55~116ms |
| crate 번호 | 15~37ms |
| 최단 경로 | 10~27ms |
| 합계 | 721~1,384ms |

- 가장 긴 단계는 비교. 세 번 누르면 첫째와 둘째 계산이 이 단계를 끝낼 때까지 셋째와 함께 돌아, 셋째가 조금 늦어짐(위 표의 1.02~1.04배)

그 밖(같은 실행 셋):

| 항목 | 전 | 후 |
|---|---|---|
| 키 109개 중앙값 | 3.4~5.4ms | 3.5~7.6ms |
| 키 109개 최대 | 25.1~46.8ms | 27.5~55.4ms |
| 결과 넣기와 그리기(앱 스레드) 최대 | 24.6~48.8ms | 24.9~41.9ms |
| 커서 유지(커맨드 목록, 트리, 함수 칸) | | 세 실행 모두 그대로 |

- 키 시간은 부하 차이 안에서 같음. 결과를 넣을 때 커서를 되돌리는 일은 옮긴 칸이 있을 때만 하고, 56k 회차에서 결과 넣기와 그리기 최대가 18.8~33.8ms

### 데스크톱: 파일 메뉴

#### 바꾼 것

- Tauri에 들어 있는 메뉴 API(`tauri::menu`, 이미 잠금 파일에 있는 muda 0.20.0)로 창에 메뉴를 붙임. 새 crate와 플러그인 없음
- 파일(F) 메뉴
  - 열기… (Ctrl+O): 웹뷰를 `/?open`으로 보냄. 파일을 고르는 화면이 나오고, 열린 파일이 있으면 "<이름> 화면으로 돌아가기" 링크가 붙음
  - 최근 파일: 마지막으로 연 경로 8개, 새것이 위. 없어진 파일은 흐리게(고를 수 없음) 하고 "(없음)"을 붙임. 비어 있으면 "(없음)" 한 줄
  - 다시 불러오기 (Ctrl+R): 보고 있는 파일을 경로에서 다시 읽음(JSON은 캐시 키로 바뀌었는지 봄). 경로가 없는 파일(고르는 화면의 단추로 고른 것)은 페이지만 다시 읽음
  - 끝내기 (Ctrl+Q): `AppHandle::exit(0)`. 직접 만든 항목이라 Tauri의 종료 이벤트를 지나고, 끝날 때 쓰던 캐시를 기다리는 것은 전과 같음
- 고르는 화면에 경로 입력 칸과 "경로로 열기" 단추를 더함(`POST /open-path`). WebKitGTK의 파일 단추는 내용만 주고 경로를 주지 않아서, 메뉴로 다른 파일을 열고 최근 파일에 남기려면 경로가 필요했음
- 최근 파일 목록은 Tauri의 `app_config_dir` 아래 `recent.json`(Linux는 `~/.config/dev.repo-atlas.desktop/recent.json`). 경로 문자열의 JSON 배열. 정규 경로로 바꿔 같은 파일이 두 번 들어가지 않음. 옆 파일에 쓴 뒤 이름을 바꿈
- 목록에 들어가는 것: 인자로 준 파일, 끌어다 놓은 파일, 경로로 연 파일, 최근 파일로 연 파일. 열기에 성공했을 때만. pack HTML도 들어감
- 인자로 준 파일은 설정 폴더를 알기 전에 열릴 수 있음. 그때는 메모리에 두었다가 메뉴를 만들 때 저장된 목록 앞에 붙여 씀
- 메뉴 목록은 창 스레드에서 그때의 목록으로 다시 만듦(`run_on_main_thread`). 다른 스레드는 목록 잠금을 잡은 채 창 스레드를 기다리지 않음
- 메뉴 줄 때문에 창 안 웹뷰가 메뉴 높이(Xvfb 화면에서 약 26px)만큼 낮아짐. 창 크기 1440x900은 그대로 둠

#### 확인 (Xvfb, xdotool)

`xdotool`(1:3.20160805.1-5build1)을 `apt-get install`로 설치함. 7-3과 같이 `xvfb-run -a -s "-screen 0 1920x1200x24"` 안에서 `dbus-run-session --`, `NO_AT_BRIDGE=1`, 설정과 캐시 폴더는 `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`로 작업 폴더 아래. 키는 `xdotool windowfocus` 뒤 `xdotool key`(XTEST)로 보냄. 페이지마다 도는 시험 스크립트(`REPO_ATLAS_PROBE`)가 sessionStorage에 페이지 종류를 쌓고, 고르는 화면이면 경로 칸에 포커스를 줌(사용자가 칸을 누르는 것 대신). 어느 파일이 보이는지는 창 제목(`xdotool getwindowname`)으로 봄.

| 단계 | 결과 |
|---|---|
| a.json(strata 사본)으로 시작 | 제목 "a.json - Repo Atlas", 메뉴 줄 "파일(F)" |
| Ctrl+O | 고르는 화면(`?open`), "a.json 화면으로 돌아가기" 링크 |
| 경로 칸에 b.json(synth-small 사본) 경로를 `xdotool type`, Enter | 제목 "b.json - Repo Atlas", 읽고 검사하고 패킹함 |
| Ctrl+R | b.json을 다시 열고 캐시에서 읽음(`cached` 마크) |
| 끝난 뒤 `recent.json` | [b.json, a.json] |
| a.json을 옮기고 인자 없이 시작, Alt+F, 아래, 오른쪽 | 최근 파일 목록: "1 …/b.json", "2 …/a.json (없음)"이 흐리게(화면 캡처로 확인) |
| Enter | b.json이 캐시에서 열림 |
| a.json으로 시작, 4초 뒤 Ctrl+Q | 47ms 안에 종료 코드 0 |

- 단위 시험 `recent_files_newest_first_at_most_eight`: 10개를 넣으면 새것부터 8개, 다른 모양의 같은 경로는 한 번, 쓰고 읽은 목록이 같음, 망가진 파일과 없는 파일은 빈 목록
- 끌어다 놓기는 여전히 흉내 내지 못해 시험하지 않음(8-4와 같음)

#### 56k 시작 시간

메뉴가 시작을 늦추지 않는지 보려고 `p72-56k.html`을 바꾸기 전 실행 파일과 번갈아 세 번씩 엶(probe-first.js, 부하 7.2~8.6).

| 회 | 전: 페이지 | 전: 커맨드 목록 | 후: 페이지 | 후: 커맨드 목록 |
|---|---|---|---|---|
| 1 | 1,463ms | 9,680ms | 920ms | 7,128ms |
| 2 | 1,311ms | 6,212ms | 619ms | 4,176ms |
| 3 | 994ms | 5,615ms | 478ms | 3,788ms |

- 부하가 높아 값이 크게 흔들림. 바꾼 뒤가 늦어지지 않은 것만 말할 수 있음. 조용할 때 다시 재지 못함

### 데스크톱: 페이지 캐시 크기

#### 바꾼 것

- 캐시 페이지를 쓴 뒤 폴더를 정리함(`cache::prune`). 페이지 16개, 1GB(`MAX_PAGES`, `MAX_BYTES`)를 넘으면 가장 오래전에 쓴 페이지부터 지움. 방금 쓴 페이지는 혼자 한도를 넘어도 남김
- "쓴 때"는 파일 수정 시각. 캐시에서 읽으면 수정 시각을 지금으로 바꿈(`File::set_modified`). 그래서 자주 여는 파일이 남음
- 같은 경로를 다시 열 때 키가 다른 페이지는 바로 지움. 전에는 새 페이지가 덮어쓸 때까지 남았고, 파일이 검사 오류로 바뀌면 계속 남았음
- 끝나지 못한 쓰기 파일(`*.tmp<pid>`)은 하루가 지난 것만 지움. 다른 앱이 쓰는 중일 수 있어서
- 시험용 환경 변수 `REPO_ATLAS_CACHE_PAGES`, `REPO_ATLAS_CACHE_BYTES`
- 정리는 쓰기가 끝난 뒤 쓰기 스레드에서 함. 화면에 페이지를 내보내는 길은 그대로

#### 확인

단위 시험:

- `prune_keeps_the_newest_within_the_limits`: 페이지 21개(방금 쓴 것이 가장 오래된 시각)에서 16개 제한이면 가장 오래된 5개를 지우고 방금 쓴 것은 남김. 하루 지난 쓰기 파일은 지우고 10초 된 것과 다른 파일은 남김. 바이트 제한 500(페이지 100바이트)에서 방금 쓴 것과 가장 새 4개. 혼자 5,000바이트인 페이지는 남김
- `entry_with_another_key_is_removed`: 파일을 바꾼 뒤 다시 열면 이전 페이지 파일이 지워짐

Xvfb에서 strata 사본(페이지 954,854바이트) 20개를 하나씩 엶. 페이지 이름은 페이지 앞머리의 키에서 읽음.

| 단계 | 남은 페이지(오래전에 쓴 것부터) |
|---|---|
| c01~c18 | 16개: c03~c18 |
| c05 다시(캐시에서 읽음) | c05가 맨 뒤로 감, 16개 그대로 |
| c19 | 16개: c03이 지워지고 c04 c06…c18 c05 c19 |
| c08을 검사 오류 파일로 바꾸고 엶 | 15개, c08 페이지 지워짐 |
| c09를 `touch`하고 엶 | 15개, c09가 다시 만들어져 맨 뒤 |
| c20, 바이트 한도 3,341,989(페이지 3.5개) | 3개(2,864,562바이트): c19 c09 c20 |
| c01, 페이지 한도 2 | 2개: c20 c01 |

- 메뉴 시험의 첫 실행에서도 a.json, b.json 페이지 둘이 생기고, 같은 폴더에서 한도를 넘지 않음

### 정답 파일과 화면 파일

- 엔진 정답 파일, 화면 정답 파일(`crates/atlas-tui/tests/screens/`) 모두 바뀌지 않음
- `viewer/dist/`도 바뀌지 않음(`atlas-wasm`이 쓰는 crate를 고치지 않음). `check.sh`의 다시 빌드 비교 통과
- 데스크톱의 고르는 화면(`desktop/src/open.html`)이 바뀜. 뷰어 페이지와 pack HTML은 그대로

### 확인 명령

- `bash scripts/check.sh` PASS
- `scripts/check-desktop.sh` PASS
- `cargo test --locked --release`(desktop/) 단위 시험 3개 통과
- `node lockage2.mjs desktop/Cargo.lock 2026-11-11`: 416개 중 0개. 루트: 146개 중 0개

### 시험하지 못한 것과 남은 것

- 터미널: 한 단계 안에서는 멈추지 못함. 가장 긴 비교 단계(264~491ms) 동안 앞 계산이 새 계산과 CPU를 나눠 씀. 엔진의 `merged`와 `diff`가 중간에 멈출 길을 주면 더 줄일 수 있음(이 묶음은 엔진을 바꾸지 않음)
- 터미널: `merged`와 `diff`는 서로 기대지 않아 나란히 돌릴 수 있음. 한 번 바꾸는 시간 자체를 줄이는 일이라 이번에는 하지 않음
- 터미널: 커서 유지는 사용자가 옮긴 칸만 함. 고른 커맨드가 새 스냅샷에 없으면 8-4처럼 맨 앞 커맨드로 감. 히스토리 창과 검색 결과 창은 원래 결과가 와도 그대로라 손대지 않음
- 데스크톱: 메뉴는 Linux(GTK)에서만 확인함. macOS는 앱 메뉴가 따로 있어 "파일" 메뉴의 자리가 다를 수 있고, 빌드하지 않음
- 데스크톱: 메뉴 줄만큼 웹뷰가 낮아져 7-3과 8단계의 WebKitGTK 화면 비교(1440x900 창)는 그대로 다시 돌리면 크기 차이가 날 수 있음. 다시 돌리지 않음
- 데스크톱: 고르는 화면의 "파일 열기" 단추로 고른 파일은 경로가 없어 최근 파일에 들어가지 않음. Tauri dialog 플러그인 같은 새 crate를 쓰지 않는 한 WebKitGTK에서 경로를 얻을 길이 없음
- 데스크톱: 56k 시작 시간은 부하 7~9에서만 잼

### 이 묶음 밖에서 바꾼 것

- README.md의 터미널(`tui`) 줄과 데스크톱 앱 절의 캐시 줄, 메뉴와 최근 파일 줄 두 개
- 시스템: `xdotool` 패키지를 apt로 설치함(Xvfb에서 키를 보내려고)

## 남은 것 (모아 둠)

- 9-1: 목록은 첫 화면 뒤 프레임마다 채움. 56k에서 다 차기까지 Chromium에서 2.0~2.3초라 바로 아래로 내리면 잠깐 빈 곳이 보일 수 있음. wasm이 약 88KB 커짐(opt-level 3). 패킹은 문자열 번호 매기기(약 370ms)가 한 스레드에서 가장 김
- 9-2: GitHub Actions에서 실제로 돌려 보지 않음(YAML만 확인). tokio-console의 clap derive `match`를 서브커맨드로 못 찾고, rustypaste는 라우트 11개에 HTTP 커맨드 7개라 추출기를 더 볼 곳이 있음
- 9-3: 주기 작업 루프가 있는 실제 저장소에서 시험하지 않음. `select!` 안의 tick, 그 자리에서 쓴 클로저 루프는 커맨드로 만들지 않음
- 9-4: 끌어다 놓기는 Xvfb에서 시험하지 않음. 파일 고르기 버튼으로 연 파일은 경로를 몰라 최근 파일에 남지 않음(열기 화면에 경로 칸을 더해 둠)
- macOS, Windows는 빌드도 하지 않음
