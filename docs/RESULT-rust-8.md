# Rust 전환 8단계 결과: CI에서 쓰기와 남은 것 정리

계획: `docs/PLAN-rust-8.md`. 측정은 모두 2026-11-25, 이 저장소의 개발 VM에서 함.

## 진행

- 네 묶음을 하위 에이전트 넷이 각자 git worktree에서 나란히 진행함(약 30~52분). 끝난 뒤 main에 8-1, 8-2, 8-3, 8-4 차례로 옮김(cherry-pick). 충돌은 `viewer/dist/atlas.wasm` 하나였고 다시 빌드해 풀었음
- 합치는 동안 잠금 파일에서 2주가 안 된 판을 찾아 되돌림. npm 쪽은 하위 에이전트 하나를 더 써서 8-5로 함
- 아래 8-1~8-5 절은 각 에이전트가 쓴 결과이고, 시간은 다른 에이전트가 빌드하던 중에 잰 것(부하 평균 2~17). 그래서 합친 뒤 조용할 때 다시 잰 값을 먼저 둠

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 8-1 검사 속도 | 56k 검사 1초 이내, 검사 결과 바이트 단위로 같음 | 지킴. 0.48초(전 3.4초). 입력 74개의 텍스트와 JSON 결과 148개가 같음 |
| 8-2 CI 이어 붙이기 | `--commits A..C`와 `A..B` 뒤 `--append`가 바이트 단위로 같음, 조상이 아니면 실패 | 지킴. 시험 저장소와 extract-mini 히스토리 둘 다 같음. 시험 추가 |
| 8-3 어댑터 | 새 고정 사례에서 커맨드와 핸들러가 정답과 같음, 기존 정답 파일 그대로 | 지킴. extract-svc 커맨드 13개(HTTP 8, gRPC 3, 실행 파일 2) |
| 8-4 앱 마무리 | 구간을 바꾸는 키 50ms 이내, 두 번째 열기가 pack HTML과 0.3초 안쪽, 라이선스 고지 | 지킴. 키 최대 13ms, 두 번째 열기 3.80~3.83초(pack HTML 3.75~3.90초), `THIRD-PARTY-NOTICES.md` |

## 합친 뒤 다시 잰 값 (56k, 부하 평균 3 안팎)

| 항목 | 7단계 | 8단계 |
|---|---|---|
| `validate()`만(`cargo run --release -p atlas-model --example validate_time`) | 3.4초 | 0.48초(4번 475~498ms) |
| `repo-atlas validate` 전체 | 6.1초(7단계에 잰 값, 같은 부하 아님) | 1.19~1.70초(3번) |
| 터미널: 구간을 바꾸는 키 처리 | 0.72~0.79초, 화면 멈춤 | 7.5~13.3ms. 결과가 화면에 나오기까지 0.70~1.12초, 세 번 연달아 누르면 1.35초 |
| 데스크톱: pack HTML 열기, 커맨드 목록까지 | 3.70~3.76초 | 3.75~3.90초 |
| 데스크톱: JSON 처음 열기 | 7.50~7.52초 | 5.57~5.62초 |
| 데스크톱: 같은 JSON 두 번째 열기(캐시) | 7.5초(캐시 없음) | 3.80~3.83초 |

- 데스크톱 JSON 처음 열기가 준 것은 8-1 덕분. 검사가 패킹(2.2초에 끝남)보다 먼저 끝나서, 이제 패킹이 가장 김
- 7단계 기준이던 "데스크톱 56k 첫 화면 3초"는 여전히 못 지킴. 웹뷰가 페이지를 받은 뒤 뷰어가 시작하는 2.8~3.0초가 그대로임

## 합치면서 한 것

### 뷰어 wasm이 다시 빌드되지 않던 문제

- 새 worktree에서 `scripts/check.sh`가 b2803f2(손대기 전)부터 실패함: 깨끗하게 빌드한 `atlas.wasm`이 커밋된 것과 다름. 에이전트 셋이 따로 같은 것을 알림
- main 체크아웃에서는 빌드 캐시가 커밋된 바이트를 다시 만들어 통과했음. 새 대상 폴더로 빌드해 보니 main에서도 1,516,933바이트(커밋된 것은 1,517,245바이트)
- 원인(8-4가 찾음): rust-src 컴포넌트가 있으면 rustc가 std 경로를 로컬 사본으로 바꿔 넣고, 캐시 상태에 따라 두 경로가 섞임. `scripts/build-viewer.sh`에 그 경로를 `/rustc/<커밋>`으로 되돌리는 규칙을 더함. 바뀐 것은 패닉 위치 문자열뿐
- 8-3이 따로 만든 wasm 커밋은 옮기지 않음. 합친 뒤 깨끗하게 다시 빌드해, 새 대상 폴더에서 만든 것과 바이트 단위로 같은 것을 확인하고 커밋함
- 7단계까지 커밋된 wasm도 깨끗한 빌드로는 다시 만들 수 없던 상태였음

### 잠금 파일의 2주 안 된 판

- 루트 `Cargo.lock`에 2026-11-11 뒤에 나온 판 12개(clap 4.6.10, anyhow 1.0.105, regex 1.13.2, zlib-rs 0.6.9 등)가 2단계 첫 Rust 커밋(69a28c4)부터 있었음. 단계마다 새로 들어온 crate만 확인해서 놓쳤음. 모두 앞 판으로 고정
- `fixtures/extract-mini/Cargo.lock`의 10개(hyper 1.13.0, url 2.5.9 등)도 앞 판으로. 색인을 다시 만들어도 `index.scip`는 그대로
- `viewer/package-lock.json`의 15개는 8-5에서 고침. 빌드 결과(`viewer/dist`)는 그대로
- 고친 뒤: 루트 146개, extract-mini 111개, extract-svc 145개, desktop 416개, npm 110개 모두 2026-11-11 이전 판
- regex와 hashbrown이 바뀌어 wasm을 다시 빌드함. 정답 파일과 화면 비교 항목은 그대로

### 규칙에서 벗어난 것

- 8-4 에이전트가 처음 `cargo metadata`를 돌릴 때 `CARGO_HTTP_USER_AGENT` 없이 다른 플랫폼용 crate 약 90개를 crates.io에서 받음. cargo 기본 User-Agent였고 개인 정보는 보내지 않음

### 확인

- `scripts/check.sh` PASS, `scripts/check-desktop.sh` PASS, `node scripts/third-party-notices.mjs --check` 최신
- 웹 화면: 고정 사례 셋을 패킹해 7-3에서 만든 비교 항목(635개)을 headless Chromium에서 돌림. 8-1~8-4를 합친 뒤와 잠금 파일을 고친 뒤 두 번 모두 7단계와 같음
- 데스크톱: 같은 비교 항목을 WebKitGTK(Xvfb)에서 돌려 Chromium 결과와 같음

## 8-1 검사 속도

계획: `docs/PLAN-rust-8.md` 2장. 고친 곳은 `crates/atlas-model`(`validate.rs`, `js.rs`, `hash.rs`, 시험, example). 측정은 2026-11-25, 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음 셋이 같은 VM에서 빌드하던 때라 부하 평균이 4~17로 오르내렸다. 그래서 이전 판과 새 판을 번갈아 돌려 같은 때의 값끼리 비교했다.

### 바꾼 것

시간을 잰 방법: `validate()` 안 구간마다 `Instant`로 시간을 찍는 임시 계측 빌드(커밋하지 않음). `perf`는 커널 설정을 바꿔야 해서 쓰지 않음.

| 구간 | 원인 | 고친 것 |
|---|---|---|
| 커밋 재생의 엣지 걸러내기 | 엣지 20만 개를 JSON 값 참조 쌍으로 들고, 함수를 지운 커밋(50개)과 지운 엣지(200건)마다 20만 개 전체를 `strict_eq`로 비교함. 값이 88MB 문서 곳곳에 흩어져 있어 비교마다 캐시를 놓침 | 엣지 끝을 `===` 키(u32)로 바꾸는 `StrictKeys`를 둠. 함수 집합(`fns`, `ever`)은 키별 플래그. 걸러내기는 정수 비교 |
| 함수 본문 해시 | `normalize`가 본문을 글자 배열로 옮긴 뒤 글자 하나씩 내보냄 | UTF-8 바이트로 훑고, 그대로 내보내는 글자가 이어지면 한 조각으로 붙임 |
| 레코드 훑기(`walk`) | 레코드와 필드마다 경로 문자열(`base.functions[3].hub`)을 만들고, 키 순서를 담을 Vec을 할당함 | 경로는 부모를 가리키는 값으로 들고 문제가 있을 때만 글자로 만듦. 키 순서는 할당 없이 돎. 하위 레코드가 아닌 필드는 찾지 않음 |
| 닿지 않는 함수 찾기 | 엣지마다 id 문자열을 복사해 SipHash 맵에 넣음 | 키마다 노드 번호를 한 번 매기고 인접 배열로 훑음 |
| 엣지 검사 | 문제가 없어도 메시지용 문자열 셋을 엣지마다 만듦 | 문제가 있을 때만 만듦 |

- 작은 집합(`crates`, 커밋 sha)의 해시를 SipHash에서 크레이트 안의 Fx 해시로 바꿈
- `StrictKeys`는 문자열 키를 따로 복사해 둠. id가 함수 본문 옆에 흩어져 있어서, 빌려 온 문자열과 비교하면 엣지 하나에 캐시 미스가 둘씩 남(시험 프로그램에서 엣지 끝 40만 번 찾기 168~275ms, 복사본은 60~92ms)
- 새 의존성 없음. 스레드 없음(wasm에서도 같은 코드)

#### JS와 같은 뜻을 지키는 방법

- `StrictKeys`는 `strict_eq`와 같은 묶음으로 키를 줌. 객체와 배열은 무엇과도 같지 않으므로 하나마다 따로 키를 받고, `find`로는 찾지 못함. `keys_follow_strict_eq` 시험이 값 18개의 모든 쌍에서 둘이 같은지 확인
- JS `Set`(SameValueZero)과 `===`는 NaN이 없는 JSON 값에서 같음. 그래서 `fns`와 `ever`를 키 플래그로 바꿔도 결과가 같음
- 닿지 않는 함수 찾기는 이전처럼 `String(id)` 기준. `0`과 `-0.0`, 2^53을 넘어 같은 double이 되는 정수처럼 `===`로는 같아도 글자가 다른 값이 들어오면, 키 대신 값마다 글자를 다시 읽음(`number_ids_reach_by_text` 시험. 키만 쓰도록 바꾸면 이 시험이 실패하는 것을 확인함)
- `Object.keys` 순서(배열 번호 키 먼저)는 `object_entries`가 그대로 지킴. `keys_like_js` 시험에 번호 키가 없는 경우를 더함
- `normalize`는 찾는 기호(따옴표, 빗금, `#`, 역빗금, 줄바꿈)가 모두 ASCII이고, 여러 바이트 글자의 바이트는 ASCII가 아니어서 바이트로 훑어도 같은 자리를 찾음. 이전 글자 판을 `tests/normalize_reference.rs`에 그대로 옮겨 두고 대조함

### 확인

- 바이트 비교: 바꾸기 전에 b2803f2의 release 바이너리로 `repo-atlas validate <파일>`과 `repo-atlas validate --format json <파일>`의 출력과 종료 코드를 저장하고, 새 바이너리 출력과 `diff -r`. 입력 74개, 파일 148개가 모두 같음

| 입력 | 개수 |
|---|---|
| `fixtures/*/atlas-data.json`(extract-mini, strata, synth-small) | 3 |
| `fixtures/validate/cases.json`의 사례를 하나씩 파일로 푼 것 | 59 |
| 56k 합성 데이터(synth3.json, 검사 통과) | 1 |
| 무작위로 망가뜨린 데이터: 56k에 50, 500, 3,000건(오류 73, 570, 5,000건), strata에 40, 200건, synth-small에 300건 | 6 |
| 숫자 id 데이터: `0`과 `-0.0`, 9007199254740992와 9007199254740993, `1e2`와 `100`, `"100"`이 섞인 strata 4개와 작은 문서 1개 | 5 |

- 망가뜨린 데이터의 오류는 검사 코드 35가지에 걸침(필드 형식, 모르는 필드, 지운 엣지와 함수, 사라진 핸들러, 닿지 않는 함수 등)
- 새 시험: `tests/normalize_reference.rs`(해시 사례, 고정 사례 세 개의 본문 전부, 무작위 글 2만 개를 이전 판과 대조), `keys_follow_strict_eq`, `number_ids_reach_by_text`
- `scripts/check.sh` PASS

### 측정

`validate()` 단독(JSON 파싱 뺀 것). 이전 판과 새 판을 같은 시험 프로그램으로 번갈아 돌림. 새 판은 `cargo run --release -p atlas-model --example validate_time -- <파일>`로도 잴 수 있음.

| 항목 | 이전 | 이후 | 기준 |
|---|---|---|---|
| 56k 검사(파싱 뺀 것), 6회씩 | 3.51~4.59초 | 0.59~0.68초 | 1초 이내 |
| `repo-atlas validate synth3.json` 전체(`/usr/bin/time`), 5회씩 | 3.68~4.06초 | 1.21~1.56초 | |
| 같은 실행의 최대 메모리 | 464MB | 464MB | |
| 본문 해시 58,591개(62MB)만, 6회 | 441~458ms | 193~204ms | |

구간별 시간(임시 계측 빌드, 4~6회 돌려 구간마다 가장 짧은 값. 그래서 구간을 더한 값과 전체가 맞지 않음):

| 구간 | 이전 | 이후 |
|---|---|---|
| base 함수(본문 해시 포함) | 501ms | 258ms |
| base 엣지 | 154ms | 84ms |
| 커밋 재생 | 2,271ms | 50ms |
| 레코드 훑기 | 192ms | 56ms |
| 닿지 않는 함수 찾기 | 227ms | 25ms |
| 그 밖(crate, 커맨드, 테스트, 정책, ui) | 2ms | 2ms |
| 전체(가장 짧은 회) | 3,405ms | 500ms |

- 바꾸기 전 처음 잰 값(부하 평균 3.8): 이전 판 검사만 3.16~3.30초, 전체 3.64~3.70초
- 7단계 결과 문서의 `repo-atlas validate` 6.1초는 이번에 다시 재지 못한 조건의 값. 이번에 이전 바이너리로 잰 전체 시간은 부하에 따라 3.5~6.0초
- CLI 전체 시간의 남은 부분은 대부분 JSON 파싱(부하에 따라 0.5~1.4초)과 파일 읽기. 파싱은 `atlas-cli`가 하는 일이라 이 묶음에서 건드리지 않음

### 정답 파일과 화면 파일

- 정답 파일과 화면 파일은 바뀌지 않음
- `viewer/dist/atlas.wasm`이 바뀜(1,516,517바이트). `atlas-wasm`이 `atlas-model`을 쓰므로 `check.sh`가 다시 만든 파일을 커밋함
- 주의: b2803f2의 소스 그대로 이 VM에서 만든 wasm도 커밋된 파일과 다름(만든 것 1,516,933바이트, 커밋된 것 1,517,245바이트). `git archive`로 다른 폴더에 푼 사본에서도 같은 1,516,933바이트가 나와 폴더 경로 탓은 아님. 그래서 8단계를 시작할 때부터 worktree에서는 `check.sh`가 wasm 비교에서 멈춤. 네 묶음을 합친 뒤 한 번 다시 만들어야 함

### 남은 것

- 남은 시간의 절반은 본문 해시(약 200ms). 나머지는 문서 곳곳에 흩어진 레코드를 읽는 비용
- 지운 엣지는 아직 한 건마다 엣지 목록 전체를 훑음(커밋 재생 50ms 중 약 20ms). 커밋마다 한 번에 훑도록 묶을 수 있음
- 부하가 낮은 상태에서는 재지 못함. 다른 묶음의 빌드가 끝난 뒤 다시 재면 값이 더 작을 수 있음

## 8-2 CI 이어 붙이기

계획: `docs/PLAN-rust-8.md` 2장 8-2. 측정은 모두 2026-11-25, 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음의 작업이 같은 VM에서 돌고 있어 부하(load average)가 4.5~14였음.

### 바뀐 것

- `repo-atlas build <폴더> --append <데이터> [--to <커밋>] [--out <파일>]`
  - 데이터의 마지막 커밋 뒤부터 `--to`(기본 HEAD)까지 first-parent 커밋만 임시 worktree에서 색인하고 커밋으로 더함
  - 앞 스냅샷은 마지막 커밋을 다시 색인하지 않고 데이터의 변경분을 다시 적용해 얻음(`atlas_model::History`)
  - `--out`이 없으면 그 파일을 고쳐 씀. 다 만든 뒤에 한 번 씀
  - `--commits`, `--last`, `--scip`과 함께 쓰면 사용법 오류. `--to`는 `--append`가 있어야 씀
- 거부(종료 코드 2, 파일은 그대로). git 확인을 먼저 하고 데이터 검사는 그 뒤에 함
  - 데이터에 커밋 히스토리가 없음: "커밋 히스토리가 없어 이어 붙일 곳을 모름. 처음 한 번은 --commits A..B 또는 --last N으로 만들 것"
  - 마지막 커밋을 저장소에서 못 찾음
  - 마지막 커밋이 끝 커밋의 조상이 아님(뒤로 가는 `--to`, rebase, force push, 다른 브랜치): "…의 조상이 아님. 히스토리를 다시 썼거나(rebase, force push) 다른 브랜치임"
  - 조상이지만 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). 이때 `--commits`로 만든 것과 같은 커밋 목록이 나오지 않으므로 거부함
  - 기존 데이터 검사 오류
- 새 커밋이 없으면(마지막 커밋이 끝 커밋과 같음) 오류로 보지 않음. CI가 같은 커밋에서 다시 돌 수 있어서임. "새 커밋 없음"을 보이고 종료 코드 0. 데이터는 그대로 두고, `--out`이 다른 파일이면 그대로 복사함
- `crates/atlas-extract/src/history.rs`
  - `extend(data, prev, steps)`: 데이터에 커밋을 더함. `assemble`은 이제 `extend`를 기준 스냅샷에서 부르는 것
  - `last_snapshot(data)`: 마지막 커밋의 스냅샷을 `Base`로 돌려줌
- `crates/atlas-cli/src/build.rs`: 커밋마다 색인하는 부분을 `walk`로 빼서 `--commits`와 `--append`가 같이 씀
- 문서: `docs/BUILD-GUIDE.md` 2.7, README의 build 옵션 줄

### 바이트 단위로 같게 하려고 바꾼 규칙 둘

처음 만든 그대로는 `--commits A..C`와 `A..B` 뒤 `--append`의 결과가 두 곳에서 달랐음. 둘 다 `--commits` 쪽 규칙을 고쳐 맞춤. 데이터 형식(repo-atlas/1)과 엔진 계산 규칙은 그대로임.

| 다른 곳 | 이유 | 고친 것 |
|---|---|---|
| 변경분의 `removed` 순서(함수 id, 엣지, 커맨드 id) | 앞 스냅샷의 순서를 따랐음. 추출한 스냅샷은 소스 순서이고, 데이터에서 다시 적용한 스냅샷은 앞 커밋에서 추가된 레코드가 뒤로 감 | `removed`를 정렬해서 씀(엣지는 from, to 순). 다시 적용할 때 순서는 결과에 영향이 없음 |
| 테스트의 `since` | 중간 스냅샷에서 빠졌다가 다시 들어온 테스트는 처음 나온 커밋(기준 스냅샷에 있었으면 없음)이었음. 데이터에는 마지막 스냅샷의 테스트만 있어서 이어 붙일 때는 이 정보가 없음 | 테스트가 빠졌다가 다시 들어오면 다시 들어온 커밋이 `since`. DATA-SCHEMA의 "이 테스트가 추가된 커밋"과 맞고, 마지막 스냅샷의 테스트만으로 정해짐 |

- 정렬을 빼면 시험용 저장소 시험이 실패함을 확인함(C 커밋의 `removed`가 추출 쪽 `[calc::square, calc::double]`, 이어 붙인 쪽 `[calc::double, calc::square]`)
- 정답 파일과 화면 파일은 바뀐 것이 없음. 고정 사례 가운데 `history.rs`로 만든 히스토리 데이터를 정답으로 둔 것이 없음
- 두 규칙 모두 `--commits`로 새로 만드는 데이터에도 적용됨. 5단계에서 만든 mdBook 데이터를 지금 다시 만들면 `removed`의 순서가 바뀔 수 있음(다시 만들어 보지는 않음)

### 확인

- `crates/atlas-cli/tests/cli.rs`의 `append_gives_the_same_bytes_as_one_full_build`: 시험 안에서 git 저장소를 만들고 실제 rust-analyzer로 색인함
  - 커밋: A, B(함수, 엣지, 커맨드 추가, 함수 수정과 삭제, 테스트 교체), C(함수 둘, 엣지 둘, 커맨드 둘 삭제, 새 파일, 빠졌던 테스트가 다시 들어옴), D(줄 번호만 바뀜, 새 crate), E(C에서 갈라진 브랜치 S의 머지). 커맨드는 저장소의 `atlas.toml` `[[commands]]`로 넣음
  - `--commits A..HEAD`로 한 번에 만든 파일과, `--commits A..B` 뒤 `--append --to C`, 다시 `--append`(HEAD까지, 제자리에 씀)로 만든 파일이 바이트 단위로 같음. 커밋 목록에 S는 없음
  - 새 커밋 없음: 종료 코드 0, "새 커밋 없음", 다른 `--out`에 같은 바이트로 복사
  - 거부: `--to A`(뒤로 감), 이어지지 않는 커밋(`git commit-tree`로 만든 부모 없는 커밋), 옆 브랜치 커밋 S, 히스토리 없는 데이터. 넷 다 종료 코드 2, 기대한 메시지, 파일은 그대로. `--append`와 `--commits`를 함께 쓰면 종료 코드 2
  - rust-analyzer를 실행하지 못하면 건너뜀(메시지를 남김)
- `crates/atlas-extract/tests/history.rs`의 `extending_written_data_gives_what_one_assemble_gives`: git 없이 고정 사례 데이터로 스냅샷 다섯을 만들고, 앞 셋을 `assemble`한 뒤 JSON으로 썼다 읽어 `extend`로 둘을 더한 것이 다섯을 한 번에 `assemble`한 것과 같음. 빠졌다 다시 들어온 테스트의 `since`, 정렬된 `removed`도 확인. 정렬을 빼면 실패함
- fixtures/extract-mini의 히스토리: 이 저장소에서 `fixtures/extract-mini`를 바꾼 커밋 셋(5-1, 5-2, 5-3)을 `git archive`로 꺼내 같은 제목과 날짜로 따로 git 저장소에 커밋하고 `--commits A..C`와 `A..B` 뒤 `--append`를 비교함. 바이트 단위로 같음
- `scripts/check.sh` PASS. 단, 아래 "남은 것"의 viewer/dist 문제 때문에 `viewer/dist/atlas.wasm`을 다시 만든 작업 트리에서 통과시켰고 그 파일은 커밋하지 않음

### 측정

release 빌드, rust-analyzer 1.99.1(`--rust-analyzer "rustup run 1.99.1 rust-analyzer"`), 각 3회. 두 번째 측정 묶음(load average 4.5~8)의 값.

| 저장소 | 작업 | 색인한 스냅샷 | 시간(초) | 중앙값 |
|---|---|---|---|---|
| 시험용(커밋 5, crate 3) | `--commits A..HEAD` | 5 | 29.2, 20.2, 19.1 | 20.2 |
| 시험용 | `--append`(A..D 데이터에 E) | 1 | 4.1, 3.8, 4.0 | 4.0 |
| 시험용 | `--append`(A..B 데이터에 C, D, E) | 3 | 12.2, 11.8, 11.6 | 11.8 |
| extract-mini 히스토리(커밋 3) | `--commits A..C` | 3 | 25.6, 34.1, 41.5 | 34.1 |
| extract-mini 히스토리 | `--append`(A..B 데이터에 C) | 1 | 13.5, 13.0, 19.2 | 13.5 |

- 시간은 거의 모두 rust-analyzer 색인임. 시험용 저장소는 스냅샷 하나에 3.7~5.0초(한 번 10.8초), extract-mini는 6.0~18.7초로 부하에 따라 흔들림. 기존 데이터 읽기와 추출은 두 저장소 모두 0.1초 미만
- 첫 번째 측정 묶음(load average 8~14)은 시험용 전체 18.1~37.5초, 붙이기 1개 7.2~9.8초, 3개 15.3~26.5초, extract-mini 전체 25.8~37.4초, 붙이기 1개 15.2~33.4초. 크기 관계는 같음
- 커밋 하나를 붙이는 비용은 스냅샷 하나 색인과 같고, 전체를 다시 만드는 비용은 (커밋 수 + 1)배임

56k 합성 데이터(synth3.json, 커밋 100)에서 이어 붙일 때 색인 말고 드는 시간. 이 데이터에 맞는 git 저장소가 없어서 `--append` 전체는 돌리지 못하고, 같은 함수를 임시 시험으로 불러 잼(release, 3회, 커밋하지 않음).

| 단계 | 시간(초) |
|---|---|
| 파일 읽기 | 0.08~0.14 |
| JSON 파싱 | 0.26~0.65 |
| `Atlas`로 읽기 | 0.08~0.21 |
| 검사(`validate`) | 3.39~3.71 |
| 마지막 스냅샷 만들기(`last_snapshot`) | 0.41~0.45 |
| 합계(쓰기 전 `to_value` 포함) | 4.40~5.38 |

- 검사가 대부분이고, 8-1이 줄이는 부분임. 다 만든 뒤의 검사와 파일 쓰기는 `--commits`와 같은 경로라 따로 재지 않음
- 새 커밋이 없을 때는 git 확인에서 끝나므로 검사를 하지 않음

### 남은 것

- `scripts/check.sh`의 viewer/dist 비교가 이 작업과 상관없이 실패함. 고치지 않은 b2803f2를 scratchpad에 따로 clone해 `scripts/build-viewer.sh`를 돌려도 `viewer/dist/atlas.wasm`이 커밋된 것(sha256 78a997ca…)과 다르게 나옴(47435d9e…, 1,516,933 B). 다른 경로의 clone과 이 worktree에서 같은 바이트가 나오므로 경로 탓이 아니고, 문자열 차이는 표준 라이브러리 소스 경로(`/rustc/<hash>/library/...`와 `/rust/lib/rustlib/src/rust/library/...`)뿐임. atlas-wasm은 이 묶음이 고친 crate를 쓰지 않음. 합칠 때 한 번 다시 만들어 커밋해야 함
- 새 시험은 rust-analyzer를 10번 돌려서 `atlas-cli` 시험이 41~76초 걸림(부하에 따라). `check.sh` 전체는 106초, 83초였음(두 번 잼)
- 짧은 sha 길이는 git이 저장소 크기에 맞춰 정함. 저장소가 커져 길이가 바뀌면 붙인 커밋만 sha가 길어지고, 그때 한 번에 다시 만든 데이터와는 sha 길이가 다름
- 저장소 이름, `policy`, `couplings`, `ui`는 기존 데이터의 것을 그대로 둠. `atlas.toml`을 바꾼 뒤에는 `--commits`로 다시 만들어야 같은 결과가 나옴
- 이 저장소 자체나 mdBook 같은 큰 저장소에서 붙이기 시간은 재지 않음

## 8-3 어댑터 (tonic, actix-web)

tonic gRPC 서비스 메서드와 actix-web 라우트를 커맨드로 찾는다. 새 고정 사례 `fixtures/extract-svc`에서 손으로 적은 정답과 같고, 기존 고정 사례의 정답 파일은 그대로다.

### 바뀐 것

| 어댑터 | 찾는 것 | 결과 |
|---|---|---|
| actix-web 속성 | `#[get("/p")]`, `#[post]` 등과 `#[route("/p", method = "PUT")]`. 속성의 SCIP 심볼이 `actix-web-codegen`일 때만 | 등록하는 `service(handler)` 자리에서 HTTP 커맨드 |
| actix-web 코드 | `route(path, web::get().to(h))`, `web::resource(path).route(…)`, `resource(path).to(h)` | HTTP 커맨드. 동사는 `.to`가 붙은 체인의 시작(`web::get()` 등), 없으면 `ANY` |
| actix-web 접두어 | `web::scope(prefix)`로 시작하는 체인 전체, `configure(f)`와 `service(f())`로 넘긴 함수 | axum의 `nest`처럼 함수를 따라가 접두어를 합침 |
| actix-web 미들웨어 | `wrap(from_fn(mw))`. 같은 scope나 App 체인에 등록한 핸들러 모두(`wrap` 앞뒤 상관없음) | 핸들러 → 미들웨어 `mw` 엣지 |
| tonic | 이름이 `*_server`인 모듈의 trait을 구현한 impl에서, 시그니처에 `tonic::Request`가 있는 메서드 | gRPC 커맨드. id `gRPC Inventory.GetStock`, group과 verb `gRPC`, root는 impl 메서드, reg는 메서드 이름 줄 |
| gRPC 클라이언트 | `*_client` 모듈의 `XClient` 메서드 호출. `new`, `connect` 같은 설정 메서드는 뺌 | 같은 모듈, 서비스, 메서드의 서버 구현으로 `net` 엣지(`via: "gRPC Inventory.Reserve ⇢"`, inferred) |

- 커맨드 id, 라벨, `reg`, 설명, `net` 엣지 모양은 axum과 FFI 어댑터를 따름. actix-web의 `reg`는 핸들러를 넘기는 자리(`.service(get_order)`, `.to(list_orders)`)의 줄
- 메서드 라벨의 proto 이름은 Rust 이름을 CamelCase로 되돌린 것(`get_stock` → `GetStock`). tonic-build가 proto 이름을 snake_case로 바꾸는 것의 반대
- reqwest 요청과 라우트를 맞추는 기존 `net` 규칙은 actix-web 라우트에도 그대로 적용됨
- 보고서 `adapters.rpcs`(gRPC 메서드 수) 추가. 맞는 서버 메서드가 없는 gRPC 호출은 `unmatchedRequests`에 남김. 그 서비스의 서버 구현이 색인에 하나도 없으면 남기지 않음(바깥 서비스 호출)

#### 색인에서 확인한 것과 그에 맞춘 수정 (rust-analyzer 1.99.1)

- actix-web 속성 매크로는 함수를 같은 이름의 unit struct로 바꾼다. 색인의 정의는 `svc-web 0.1.0 health#`(Struct)이고 범위는 함수 전체. 함수로 받지 않으면 핸들러가 지도에 없고 본문의 호출도 사라짐
  - `lib.rs`: 이름 위치에 syn이 읽은 fn 항목이 있으면 종류가 함수가 아니어도 함수로 받음
  - `symbol.rs`: 이런 심볼의 표시 이름을 타입 이름(`health`)으로 씀
- `#[tonic::async_trait]` impl의 메서드는 정의 범위가 impl 블록 전체로 나온다. 메서드 셋이 같은 범위가 되어 본문 호출이 한 메서드로 몰림
  - `lib.rs`: 정의 범위가 그 메서드를 감싼 impl 블록을 덮으면 syn이 읽은 메서드 범위로 좁힘. 보통 메서드는 범위가 같아서 바뀌지 않음
  - 이 두 가지를 위해 syn 파싱을 정의 수집 앞으로 옮김(`syntax.rs`에 fn 항목 범위, 라우트 속성, trait impl 블록 추가)

#### 고정 사례 `fixtures/extract-svc`

- crate 넷: `svc-proto`(메시지와 tonic 생성 코드), `svc-core`(재고 계산, 단위 테스트 1), `svc-grpc`(tonic 서버, 단항 메서드 2와 서버 스트리밍 1), `svc-web`(actix-web 앞단, gRPC 클라이언트 호출)
- protoc 없이 빌드: `inventory.rs`는 tonic-build 0.14.9의 manual builder(protoc가 필요 없음)로 한 번 만든 출력을 그대로 커밋함. 메시지는 prost-build가 쓰는 모양으로 직접 씀. `proto/inventory.proto`는 문서로 둠
- `atlas.toml`의 `exclude = ["crates/svc-proto/"]`로 생성 코드를 지도에서 뺌
- 의존성: tonic, tonic-prost 0.14.9, prost 0.14.5, actix-web 4.19.0(기능은 `macros`만), tokio 1.53.3, serde 1.0.229. 2026-11-11 뒤에 나온 판 17개를 `cargo update --precise`로 내림. `lockage2.mjs` 결과 145개 중 0개
- `cargo run -p atlas-extract --example svc-index`로 색인, `workspace.json`, `atlas-data.json`을 다시 만듦. 프로젝트 경로는 `file:///extract-svc`로 바꿈
- 정답 파일 `golden/`은 `cargo run -p atlas-engine --example golden`으로 만듦

### 확인

- `tests/svc.rs`의 기대값은 고정 사례 소스를 읽고 손으로 적음
  - 커맨드 13: HTTP 8, gRPC 3, 실행 파일 2. id, group, verb, root, reg 줄 모두

| 커맨드 | 핸들러 | 소스에서 확인한 근거 |
|---|---|---|
| `POST /api/admin/stock` | `svc_web::admin::restock` | `#[post("/stock")]`, `scope("/admin")` 안 `.service(restock)`(admin.rs 11줄), `admin::routes`는 `scope("/api")` 안 `configure` |
| `DELETE /api/admin/stock/{sku}` | `svc_web::admin::clear_stock` | `.route("/stock/{sku}", web::delete().to(clear_stock))`(admin.rs 12줄) |
| `GET /health` | `svc_web::health` | `#[get("/health")]`, `cfg.service(health)`(main.rs 22줄) |
| `GET /version` | `svc_web::version` | `.route("/version", web::get().to(version))`(23줄) |
| `GET /api/orders/{sku}` | `svc_web::get_order` | `#[get("/orders/{sku}")]`, `scope("/api")` 안 `.service(get_order)`(26줄) |
| `GET /api/orders`, `POST /api/orders` | `list_orders`, `create_order` | `web::resource("/orders")`의 `.route` 둘(29, 30줄) |
| `ANY /ping` | `svc_web::ping` | `web::resource("/ping").to(ping)`(34줄) |
| `gRPC Inventory.GetStock`, `.Reserve`, `.WatchStock` | `svc_grpc::<InventoryService as Inventory>::get_stock` 등 | `impl Inventory for InventoryService`의 메서드(svc-grpc main.rs 18, 24, 35줄) |

  - 엣지: `mw` 2(`restock`, `clear_stock` → `require_staff`, `get_order`는 없음), `net` 2(`stock_of` → `get_stock`, `reserve` → `<InventoryService as Inventory>::reserve`), `call` 13. 등록 참조(`routes → health`, `admin::routes → restock`, `→ require_staff`)는 엣지가 아님. `configure(admin::routes)`는 함수를 실제로 부르므로 `call`
  - 함수 23(생성 코드 제외), 테스트 1. `#[get]` 핸들러는 속성부터 본문까지 자기 코드를 가지고, async_trait 메서드는 각자 자기 줄 수(4, 7, 4줄)만 가짐
  - 검사 오류 0, 경고는 `fn_summary_missing` 9개뿐
- `atlas-data.json` 전체가 커밋한 파일과 같음(`matches_the_committed_data`). `repo-atlas build fixtures/extract-svc --scip …`로 만든 데이터도 repo와 commit을 빼면 같음
- 색인을 두 번 만들어 `index.scip`, `workspace.json`, `atlas-data.json`의 sha256이 같음. 홈 경로가 남지 않음
- 고정 사례 `cargo check --all-targets --locked` 경고 0
- 단위 테스트: 라우트 속성과 trait impl 읽기, 범위 좁히기(`syntax.rs`), proto 이름과 모듈 이름(`adapters.rs`), struct가 된 함수의 표시 이름(`symbol.rs`)
- 기존 동작: `extract-mini` 테스트와 정답 파일 그대로. mdBook 색인(`mdbook.scip`)과 이 저장소 색인(`scip-self`)으로 바꾸기 전(b2803f2)과 뒤의 `repo-atlas build` 출력이 바이트 단위로 같음
- `scripts/check.sh` PASS

### 측정

| 항목 | 값 |
|---|---|
| 고정 사례 첫 `cargo check --all-targets` (내려받기 포함) | 51.0초 |
| `rust-analyzer scip` (고정 사례) | 12.1초(첫 실행), 6.9초(svc-index 실행 중 "Generating SCIP finished") |
| `index.scip` / `atlas-data.json` | 198,728 B / 18,289 B |
| `repo-atlas build` 고정 사례 (release, 3회) | 0.09, 0.12, 0.11초 |
| `repo-atlas build` mdBook (release, 3회) | 바꾸기 전 0.33, 0.39, 0.38초. 뒤 0.47, 0.38, 0.42초. 최대 메모리 약 25 MB로 같음 |

- mdBook 시간 차는 3회씩만 재서 잡음과 구분하지 못함. 출력은 같음

### 정답 파일과 화면 파일

- 새로 생긴 것: `fixtures/extract-svc/golden/`의 `snapshots.json`, `diffs.json`, `search.json`. 커밋이 하나라 `diffs.json`은 빈 배열. 예시 질문 3개(한국어)는 `extract-mini`처럼 영어 코드와 맞는 것이 없어 결과가 비어 있음
- 기존 정답 파일(`strata`, `synth-small`, `extract-mini`)과 화면 파일은 바뀌지 않음
- `viewer/dist/atlas.wasm`: 이 worktree에서 `check.sh`가 다시 만든 wasm이 커밋된 것(sha256 78a997ca…)과 달라 실패함. 이 묶음의 변경을 넣지 않은 b2803f2 소스를 다른 폴더에서 빌드해도 같은 47435d9e…가 나옴. atlas-wasm은 atlas-extract에 의존하지 않음. 이 변경과 무관한 차이로 보고, `check.sh`를 통과시키려고 다시 만든 파일을 따로 커밋함. 원인은 찾지 못함

### 남은 것

- 시험하지 않은 것: 클라이언트 스트리밍과 양방향 스트리밍 메서드(시그니처가 `tonic::Request<Streaming<…>>`라 같은 규칙에 걸릴 것으로 봄), `include_proto!`로 OUT_DIR의 생성 코드를 쓰는 경우, 한 서비스 trait의 구현이 여럿인 경우
- proto 메서드 이름이 관례(UpperCamelCase)를 벗어나면 라벨이 proto와 다를 수 있음
- actix-web: `web::route().guard(guard::Get())`, `web::method(…)`는 동사를 읽지 않고 `ANY`로 둠. `#[routes]`로 속성을 여러 개 붙인 경우, `default_service`, `wrap_fn`의 클로저 미들웨어는 다루지 않음
- 색인에 등록 코드가 없는 `#[get]` 함수는 접두어 없이 속성의 경로로 남김
- `extract-svc`는 다른 crate의 고정 사례 목록(`atlas-wasm/tests/layout.rs`, `atlas-model/tests/packed.rs`, `atlas-tui` 화면 시험, `atlas-cli`의 build 시험)에 넣지 않음. 정답 파일 시험(`atlas-engine/tests/golden.rs`, `scripts/golden.mjs`)은 폴더를 찾아 자동으로 포함함

## 8-4 앱 마무리 결과

계획: `docs/PLAN-rust-8.md`의 8-4. 측정은 2026-11-25에 이 저장소의 개발 VM(8코어)에서 함. 다른 묶음의 에이전트가 같은 VM에서 빌드하고 있어서 부하 평균이 2~9였고, 부하는 표마다 적음.

### 터미널: 비교 구간 바꾸기

#### 바꾼 것

- 비교 구간을 바꾸는 키(히스토리의 Enter, `b`, `h`, `[` `]`, `d`)는 요청만 보내고 돌아옴. 합친 스냅샷, 비교, 커맨드 목록 수치, 검색 색인, crate 번호는 작업 스레드가 만듦(`atlas_tui::compute`)
- `repo-atlas tui`는 이벤트 고리를 `std::thread::scope`로 감싸 작업 스레드를 하나 둠(`atlas_tui::worker`). 엔진은 `Arc`로 나눠 씀
- 계산하는 동안 머리줄에 "계산 중 <기준>..<비교>…"가 보이고, 화면은 앞 비교 그대로 다른 키를 받음. 결과는 15ms마다 확인함
- 결과가 오면 그때의 커맨드와 함수를 지켜 화면에 넣음(전에 `set_range`가 하던 일과 같음)
- 계산하는 동안 구간을 또 바꾸면 다음 키는 요청한 구간을 기준으로 셈(`[`를 세 번 누르면 세 커밋 앞). 작업 스레드는 쌓인 요청 가운데 마지막 것만 만들고, 끝낸 뒤 더 새 요청이 와 있으면 결과를 버림. 앱 쪽도 번호가 다른 결과는 넣지 않음
- 앞 비교는 작업 스레드로 보내 거기서 해제함. 56k에서 해제에 수십 ms가 들어서 앱 스레드에서 하면 결과를 넣는 순간 멈칫함
- 요청에 그때의 커맨드를 넣어, 작업 스레드가 그 커맨드의 최단 경로도 미리 만듦. 결과를 넣고 다시 그리는 시간이 26~53ms에서 15~36ms로 줆(부하 3~4와 2에서 잰 값)
- 작업 스레드 없이 만든 `App`(시험, `compare.rs`)은 전처럼 그 자리에서 계산함

#### 확인

- 화면 정답 파일(`crates/atlas-tui/tests/screens/`)은 바뀌지 않음. 사례 셋 x 13개를 전처럼 그 자리 계산으로 한 번, 작업 스레드를 두고 단계마다 결과를 기다려 한 번 돌려 둘 다 같은 파일과 비교함
- 새 시험 `pending_comparison`: `[` 두 번을 누른 직후 머리줄에 "계산 중"이 있고 나머지 줄은 앞 화면과 같음. 첫 요청의 결과는 넣지 않고(`apply`가 false), 둘째 결과를 넣은 화면은 그 자리 계산으로 `[` 두 번을 누른 화면과 같음
- `tests/compare.rs`(strata 15건, synth-small 36건) 통과
- 실제 터미널: tmux(200x50)에서 `repo-atlas tui synth3.json`. `[`를 누르고 60ms 뒤 머리줄에 "계산 중 10bb88f..10bd77e…", 계산하는 동안 아래 화살표 두 번으로 커서가 움직임, 1.4초 뒤(부하 5~8) 새 비교가 보임. 히스토리에서 `b`도 같음. `q`로 끝내고 종료 코드 0

#### 56k 시간 (`cargo run --release -p atlas-tui --example timing -- synth3.json`, 200x50)

`timing` example은 `repo-atlas tui`처럼 작업 스레드를 둠. 구간을 바꾸는 키는 "키 처리"(키와 "계산 중" 화면 그리기), "결과가 보일 때까지"(키부터 결과를 넣고 그린 때까지), "결과 넣기와 그리기"(그중 앱 스레드가 쓰는 시간, 이 동안은 키를 받지 못함)를 따로 잼. 세 번 돌린 값(부하 2.0~2.2).

| 항목 | 7-2 | 8-4 |
|---|---|---|
| 구간을 바꾸는 키 처리(히스토리 Enter, b, h, `[`, `]`, d, `[` 세 번 연달아) | 0.72~0.79초, 화면 멈춤 | 6.3~21.7ms |
| 결과가 보일 때까지, 구간 한 번 | 0.72~0.79초 | 0.70~0.93초 |
| 결과가 보일 때까지, `d` 두 번 연달아 | | 1.16~1.47초 |
| 결과가 보일 때까지, `[` 세 번 연달아 | | 1.41~1.57초 |
| 결과 넣기와 그리기(앱 스레드) | | 14.5~36.2ms |
| 키 109개 전체 | 구간 키 빼고 최대 27.9ms | 중앙값 3.7~4.6ms, 최대 28.0~30.6ms |
| 첫 화면까지 합계 | 1.30초 | 1.33~1.38초 |

- 기준(구간을 바꾸는 키 처리 50ms 이내)을 지킴
- 계산 자체(합친 스냅샷, 비교, 수치, 색인)는 그대로라 결과가 보일 때까지는 7-2와 비슷함. 연달아 누르면 이미 시작한 계산은 끝까지 돌고 그다음 마지막 요청을 계산해서 두 번 몫이 걸림
- 바꾸기 전 코드를 같은 날 부하 8 안팎에서 잰 값은 812~899ms

### 데스크톱: 페이지 캐시

#### 바꾼 것

- JSON 파일에서 만든 페이지를 OS 캐시 폴더에 둠. 폴더는 Tauri의 경로 API(`app_cache_dir`)로 받고 그 아래 `pages/`. Linux는 `~/.cache/dev.repo-atlas.desktop/pages/`
- 파일 이름은 정규 경로의 해시이고, 파일 앞머리에 키를 적음. 키: 앱 판, 실행 파일의 크기와 수정 시각, 뷰어 해시(`desktop/build.rs`가 template, dist 셋, 글꼴, `atlas-pack` 소스를 해시), 정규 경로, 파일 크기, 수정 시각(나노초). 키가 같으면 읽기, 파싱, 검사, 패킹을 건너뛰고 그 페이지를 내보냄
- 인자로 받은 파일은 창이 뜨는 동안 읽는 것을 그대로 두고, JSON이면 Tauri가 설정을 마칠 때(0.17~0.25초)까지 캐시 폴더를 기다림. pack HTML은 기다리지 않음(캐시하지 않음)
- 처음 열 때 보이는 페이지는 7-3처럼 빠른 압축(`Level::Quickest`). 캐시에는 `repo-atlas pack`과 같은 압축(`Level::Smallest`)으로 뒤에서 다시 만들어 넣음. 다시 만든 페이지는 `repo-atlas pack synth3.json` 출력과 바이트 단위로 같음(`cmp`로 확인)
- 쓰기는 옆 파일에 쓴 뒤 이름을 바꿈. 앱이 끝날 때 쓰는 중인 캐시를 기다림
- 검사 오류인 파일, 열기 화면에서 고른 파일(경로가 없음), pack HTML은 캐시하지 않음. 끌어다 놓은 파일은 캐시를 씀
- 새 crate 없음. `desktop/Cargo.lock` 그대로이고 `lockage2.mjs`로 416개 모두 2026-11-11 이전 판

캐시 페이지를 처음에는 화면에 보인 빠른 압축 페이지 그대로 썼는데, 그 페이지는 16.1MB로 pack HTML(11.3MB)보다 커서 웹뷰가 시작하는 데 더 걸림. 같은 조건에서 번갈아 6번씩 잰 커맨드 목록 시각의 중앙값이 pack HTML 4.40초, 캐시 4.97초로 0.57초 늦었음(부하 3.8~5.9). 그래서 캐시에 넣는 페이지를 pack과 같은 압축으로 바꿈.

#### 확인 (Xvfb, strata 사본)

7-3과 같은 방법: `xvfb-run -a -s "-screen 0 1920x1200x24"` 안에서 `dbus-run-session -- repo-atlas-desktop <파일>`, `NO_AT_BRIDGE=1`, `REPO_ATLAS_PROBE=probe-first.js`. 캐시 폴더는 `XDG_CACHE_HOME`으로 작업 폴더 아래에 둠. 마크로 어느 길로 열렸는지 봄(`cached` 또는 `read, json, packed, checked`).

| 경우 | 결과 |
|---|---|
| 처음 열기 | 읽고 검사하고 패킹함, 커맨드 13개, 캐시 파일 하나 생김 |
| 다시 열기 | `cached`, 커맨드 13개 |
| `touch`로 수정 시각만 바꿈 | 다시 만듦, 그다음은 `cached` |
| 캐시 파일을 엉뚱한 내용으로 덮음 | 다시 만듦, 그다음은 `cached` |
| 실행 파일을 `touch` | 다시 만듦 |
| 심볼릭 링크로 같은 파일 | `cached`(정규 경로가 같음) |
| 검사 오류 파일 | 열기 화면, 캐시 파일 생기지 않음 |
| pack HTML | 캐시하지 않음 |

`scripts/check-desktop.sh` PASS.

#### 56k 시간 (프로세스 시작부터, ms)

pack HTML(`p72-56k.html`, 11.3MB)과 캐시가 있는 `synth3.json`을 번갈아 6번씩 엶(부하 3.3~4.2).

| 회 | pack HTML 페이지 | pack HTML 커맨드 목록 | JSON 두 번째 페이지 | JSON 두 번째 커맨드 목록 |
|---|---|---|---|---|
| 1 | 956 | 3800 | 909 | 3916 |
| 2 | 933 | 4845 | 1043 | 5003 |
| 3 | 1044 | 5175 | 1058 | 4714 |
| 4 | 927 | 4045 | 940 | 4350 |
| 5 | 981 | 4327 | 964 | 5479 |
| 6 | 1076 | 5057 | 986 | 4345 |
| 중앙값 | 969 | 4586 | 975 | 4532 |
| 최솟값 | 927 | 3800 | 909 | 3916 |

- 두 번째 열기의 커맨드 목록은 pack HTML보다 중앙값 0.05초 빠르고 최솟값 0.12초 느림. 기준(0.3초 안쪽)을 지킴. 같은 코드로 앞서 6번씩 잰 값(부하 4.2~6.0)도 중앙값 pack HTML 4.37초, 두 번째 열기 3.93초
- 짝마다 보면 -0.71초에서 +1.15초까지 흔들림. 다른 빌드가 도는 VM이라 한 번씩 크게 늦는 회가 양쪽에 다 있음
- 캐시를 읽는 데(`setup`부터 `cached`까지) 8~13ms. 페이지를 내보내는 시각이 pack HTML과 같아짐(0.9~1.1초)
- 처음 열기(캐시 없음)는 커맨드 목록까지 7.58초, 7.73초(부하 4.0~4.2). 7-3의 7.50~7.52초와 비슷함. 캐시 파일은 시작 뒤 8.0초쯤 다 써짐(페이지를 만든 4.5초쯤부터 뒤에서 패킹). 시험 고리가 7.6초에 끝내려 할 때 쓰기를 기다려서 프로세스가 0.4초 더 삶. 부하 4.4~4.6에서는 9.04초, 9.51초
- 56k 캐시 파일 11,304,887바이트

### 라이선스 고지

- `THIRD-PARTY-NOTICES.md`(새 파일): 글꼴 2개, npm 패키지 4개, Rust crate 410개
- `scripts/third-party-notices.mjs`(새 파일)가 만듦. 손으로 적은 목록 없음
  - crate: `cargo metadata --locked`로 `repo-atlas`(atlas-cli, 119개), `repo-atlas-desktop`(355개), pack HTML의 WebAssembly 엔진(atlas-wasm, `--filter-platform wasm32-unknown-unknown`, 33개)에서 일반 의존성을 따라감. build-dependencies와 proc-macro는 실행 파일에 들어가지 않아 뺌. 실행 파일 쪽은 모든 플랫폼의 의존성을 합친 것
  - npm: `viewer/package-lock.json`에서 개발용이 아닌 것(solid-js 1.9.19, seroval, seroval-plugins, csstype, 모두 MIT). `app.js`에 묶이는 것은 이 가운데 일부
  - 글꼴: WOFF2의 name 표에서 판, 저작권 줄, 라이선스 주소를 읽음
  - `--check`: 파일이 지금 의존성과 다르면 실패
- `vendor/fonts/OFL.txt`(새 파일): 두 글꼴의 저작권 줄과 SIL OFL 1.1 본문. 본문은 Rust 툴체인에 들어 있는 `OFL-1.1.txt`에서 옮김
- README에 "라이선스 고지" 절과 폴더 표 줄을 더함
- 라이선스 종류: MIT와 Apache-2.0 계열이 대부분. 그 밖에 Unicode-3.0 18개, Zlib 계열, MPL-2.0 6개(cssparser 둘, selectors 둘, dtoa-short, option-ext, 모두 데스크톱만), Unlicense OR MIT, ISC 등. LGPL은 r-efi 둘에 MIT, Apache-2.0과 함께 고를 수 있는 것으로만 있고, GPL 계열만 고를 수 있는 crate는 없음
- pack HTML 출력은 고지 때문에 바꾸지 않음. 글꼴의 저작권 줄과 라이선스 주소는 HTML 안 글꼴 파일의 name 표에 이미 들어 있음

### 정답 파일과 화면 파일

- 엔진 정답 파일, 화면 정답 파일(`crates/atlas-tui/tests/screens/`) 모두 바뀌지 않음
- `viewer/dist/atlas.wasm`이 바뀜(1,517,245 → 1,517,069바이트). 코드는 그대로이고 바뀐 것은 패닉 위치 문자열의 std 경로뿐. 이유는 아래. `golden.mjs --check` 통과. wasm이 바뀌어 pack HTML과 데스크톱 페이지의 바이트도 그만큼 바뀜

#### 뷰어 wasm 빌드 (`scripts/build-viewer.sh`)

새 worktree에서 `check.sh`를 돌리면 "viewer/dist가 소스와 달랐음"으로 실패했음. 내 변경과 상관없이 생기는 일이었음.

- rust-src 구성 요소가 있으면 rustc가 std의 `/rustc/<커밋>/library/...` 경로를 로컬 사본 경로로 바꿔 넣고, 스크립트의 `--remap-path-prefix=<sysroot>=/rust`가 그것을 `/rust/lib/rustlib/src/rust/library/...`로 만듦
- 커밋된 wasm에는 두 경로가 섞여 있었음(`/rust/lib/...` 15개, `/rustc/...` 나머지). rust-src를 넣기 전에 만든 의존 crate가 대상 폴더 캐시에 남아 있던 상태에서 빌드한 것으로 보임. 그래서 빈 대상 폴더에서는 같은 바이트를 다시 만들 수 없음
- 로컬 사본 경로를 `/rustc/<커밋>`으로 되돌리는 규칙을 마지막에 더함. 이제 rust-src 유무나 대상 폴더 캐시와 상관없이 std 경로가 모두 `/rustc/<커밋>`이 됨(새 wasm에 `/rust/lib` 0개)
- 따로 커밋함(`8단계 8-4 뷰어 wasm 빌드를 rust-src 유무와 무관하게`). 다른 묶음도 wasm을 다시 만들면 이 커밋 위에서 만들어야 바이트가 맞음

### 내 묶음 밖에서 고친 파일

- `scripts/build-viewer.sh`, `viewer/dist/atlas.wasm`: 위 이유. `check.sh` PASS에 필요했음
- `scripts/third-party-notices.mjs`: 고지 파일을 만드는 새 스크립트

### 시험하지 못한 것과 남은 것

- 캐시는 Linux에서만 확인함. macOS, Windows의 캐시 폴더 경로는 Tauri가 주는 대로이고 빌드도 안 함
- 끌어다 놓은 파일의 캐시는 코드로는 같은 길이지만 이 VM에서 끌어다 놓기를 흉내 내지 못해 시험하지 않음
- 캐시 폴더는 연 파일 경로마다 하나씩 늘고 지우지 않음(56k 하나에 11MB). 지워도 다음에 다시 만듦
- 처음 열 때 캐시용 패킹(56k에서 3.5초쯤)이 웹뷰 시작과 함께 돔. 처음 열기가 늦어진 것은 재지 못함(바꾸기 전과 같은 부하에서 나란히 재지 않음)
- 터미널: 계산하는 동안 움직인 커서는 결과가 들어올 때 고른 커맨드와 함수로 돌아감(전에 그 자리에서 계산할 때와 같은 규칙). 시작한 계산은 멈추지 못해서 연달아 누르면 두 번 몫이 걸림
- 고지 파일은 목록과 라이선스 이름만 담음. crate마다의 라이선스 본문(저작권 줄)은 넣지 않음. `check.sh`에 `third-party-notices.mjs --check`를 넣지 않음(다른 묶음이 의존성을 바꾸면 합칠 때 다시 만들어야 함)
- `cargo metadata`가 다른 플랫폼 crate 90여 개를 처음 받을 때 `CARGO_HTTP_USER_AGENT`를 정하지 않아 cargo 기본 User-Agent로 static.crates.io에서 받았음. 개인 정보는 보내지 않음
- 루트 `Cargo.lock`에는 이 묶음 전부터 2026-11-11 뒤에 나온 판이 12개 있음(clap 4.6.10, anyhow 1.0.105, regex 1.13.2 등, 7-1 커밋에도 있음). 이 묶음은 루트 `Cargo.lock`을 바꾸지 않음

## 8-5 npm 잠금 정리

`viewer/package-lock.json`에 2026-11-11 뒤에 나온 판이 15개 있었다. 모두 그날 이전 판으로 내렸다. `package.json`은 그대로이고 `overrides`도 쓰지 않았다.

### 바뀐 것

- `viewer/package-lock.json`만 바뀜. 항목 110개 가운데 15개의 판과, 그 판을 요구하는 범위(`^7.29.15` 같은 것) 몇 줄
- 위쪽 의존성(solid-js 1.9.19, babel-preset-solid 1.9.19, esbuild 0.28.2, esbuild-plugin-solid 0.6.0, typescript 7.0.2)은 모두 2026-11-11 이전 판이라 그대로 둠
- 내린 15개는 모두 다른 패키지가 끌어오는 것이고, 14개는 개발용. 개발용이 아닌 것은 csstype 하나(solid-js가 끌어옴, 타입 정의만 있음)

| 패키지 | 전 | 나온 날 | 후 | 나온 날 |
|---|---|---|---|---|
| @babel/generator | 7.29.15 | 2026-11-20 | 7.29.14 | 2026-11-11 |
| @babel/helper-string-parser | 7.29.15 | 2026-11-20 | 7.29.14 | 2026-11-11 |
| @babel/helpers | 7.29.15 | 2026-11-20 | 7.29.14 | 2026-11-11 |
| @babel/parser | 7.29.15 | 2026-11-20 | 7.29.14 | 2026-11-11 |
| @babel/plugin-transform-typescript | 7.29.15 | 2026-11-20 | 7.29.9 | 2026-09-18 |
| @babel/traverse | 7.29.15 | 2026-11-20 | 7.29.14 | 2026-11-11 |
| @babel/types | 7.29.15 | 2026-11-20 | 7.29.14 | 2026-11-11 |
| @jridgewell/resolve-uri | 3.1.3 | 2026-11-13 | 3.1.2 | 2024-02-14 |
| baseline-browser-mapping | 2.11.39 | 2026-11-19 | 2.11.36 | 2026-11-11 |
| browserslist | 4.29.6 | 2026-11-16 | 4.29.5 | 2026-10-26 |
| caniuse-lite | 1.0.30001828 | 2026-11-24 | 1.0.30001826 | 2026-11-11 |
| csstype | 3.2.4 | 2026-11-17 | 3.2.3 | 2025-11-17 |
| electron-to-chromium | 1.5.494 | 2026-11-24 | 1.5.481 | 2026-11-11 |
| node-releases | 2.0.65 | 2026-11-17 | 2.0.63 | 2026-10-31 |
| update-browserslist-db | 1.4.0 | 2026-11-16 | 1.3.4 | 2026-10-07 |

- 나온 날은 npm registry 문서의 `time` 필드(UTC)
- @babel/plugin-transform-typescript는 7.29.9 다음 판이 7.29.15라서 7.29.9로 감

### 만든 방법

- 잠금에서 늦은 15개 항목을 지우고 `npm install --before=2026-11-11T23:59:59.999Z --package-lock-only`로 그 자리만 다시 고름. 나머지 95개는 잠금에 있던 판 그대로
- 잠금 없이 같은 명령으로 처음부터 고른 결과와 바이트 단위로 같음. 그래서 semver 범위 안에서 그날 이전의 가장 새 판이고, `overrides`가 필요 없음
- `npm update <15개> --before=...`는 남아 있던 7.29.15 항목이 `@babel/parser@^7.29.15`를 요구해서 실패함(ETARGET)

### 확인

- 110개 항목 모두 registry 문서를 받아 `time[판]`을 봄. User-Agent는 `repo-atlas-build (generic client)`. 전 잠금 15개, 후 잠금 0개가 2026-11-11 뒤
- `npm ci` 성공(66개 설치). esbuild의 postinstall을 npm 12가 막았다는 경고가 나옴. esbuild 판은 그대로이고 빌드는 성공
- `./scripts/build-viewer.sh` 뒤 `viewer/dist/`의 세 파일이 전과 같음(sha256)

| 파일 | 크기 | sha256 앞 12자리 | 전과 |
|---|---|---|---|
| app.js | 114009 B | 40609aeb3f29 | 같음 |
| engine.js | 41071 B | ea98af33253c | 같음 |
| atlas.wasm | 1516653 B | 5c605cfad0ce | 같음 |

- `bash scripts/check.sh` PASS
- 정답 파일과 화면 파일 변화 없음. 화면 스크립트가 바이트 단위로 같아서 화면 동작도 같음

### 남은 것

- `THIRD-PARTY-NOTICES.md`의 csstype 줄이 아직 3.2.4. `node scripts/third-party-notices.mjs`로 다시 만들면 3.2.3이 됨. 이 묶음에서는 고치지 않음
- 잠금을 다시 고를 때는 같은 명령(`--before`)을 쓰면 됨. 검사에 쓴 스크립트는 저장소에 넣지 않음

## 남은 것 (모아 둠)

- 데스크톱 56k 첫 화면 3초: 웹뷰 안 뷰어 시작 2.8~3.0초. 웹 화면 쪽 시작을 줄여야 함
- 데스크톱 JSON 처음 열기는 이제 패킹(1.3초)이 가장 김. 캐시는 지우지 않음(파일 하나에 56k 기준 11MB)
- 터미널: 계산 중인 구간 바꾸기는 취소되지 않아, 연달아 누르면 마지막 결과까지 기다림
- 이어 붙이기: 큰 실제 저장소에서 시간을 재지 않음. `atlas.toml`을 바꾼 뒤에는 전체를 다시 만들어야 함
- 어댑터: tonic 스트리밍 RPC, `include_proto!`로 읽는 생성 코드, actix `guard`와 `#[routes]`는 시험하지 않음. extract-svc는 다른 crate의 고정 사례 목록(wasm 배치, packed, 터미널 화면)에는 아직 넣지 않음
- 라이선스: crate별 라이선스 본문은 넣지 않았고, `check.sh`가 고지 파일을 확인하지 않음
- macOS, Windows는 빌드도 하지 않음
