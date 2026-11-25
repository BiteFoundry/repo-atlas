# Rust 전환 4단계 결과

계획은 `docs/PLAN-rust-4.md`. 이 문서는 묶음별로 채운다.

## 4-1 엔진 교체

화면의 계산이 `crates/atlas-engine`을 WebAssembly로 컴파일한 엔진으로 바뀜. `viewer/engine.js`는 지움. 템플릿의 화면 코드는 그대로이고, `AtlasEngine` 자리에 `viewer/src/engine.ts`(wasm 어댑터)가 들어감.

| 항목 | 결과 |
|---|---|
| 구조 | `atlas-wasm`의 `Session`이 스냅샷과 비교를 키(`s:<i>`, `d:<기준>:<대상>`)로 받아 JSON 문자열로 답함. 레코드는 복사하지 않고 데이터 안의 위치 `[출처, 번호]`로 돌려줌 |
| 어댑터 | `engine.ts`가 위치를 화면 객체(`F`, `E`, `CMDS`)로 바꿈. 최단 경로의 엣지는 스냅샷 `E` 안의 같은 객체를 가리킴 |
| 남은 TS 계산 | `lineDiff`, `fnOps`(코드 줄 비교, 화면 표시용) |
| 빌드 | `scripts/build-viewer.sh`: cargo(`wasm` 프로필, `opt-level = "s"`, LTO) → wasm-bindgen `--target web` → `tsc --noEmit` → esbuild IIFE. 결과 `viewer/dist/engine.js`, `viewer/dist/atlas.wasm`을 커밋 |
| pack | wasm을 gzip+base64로 `atlas-wasm` 태그에 넣음. 화면은 데이터와 엔진을 함께 푼 뒤 시작 |

### 확인

- 정답 파일: `golden.mjs --check`가 wasm 엔진으로 통과. strata(스냅샷 6, 비교 15, 검색 20), synth-small(스냅샷 9, 비교 36, 검색 4), 해시 사례 49
- 전수 비교(옛 `engine.js`를 지우기 전): 두 fixture의 모든 스냅샷과 비교 쌍에서 불러오기 결과, 비교 결과, 스냅샷 객체, 커맨드별 최단 경로와 도달 범위, 함수별 촌수, 호출자, 가장 가까운 커맨드, 함수에서 시작한 탐색, 경로(함수 3개 중 1개), 검색과 검색어 분리, 코드 줄 비교를 대조. 69,936건 모두 같음
- 화면 비교: 패킹한 strata HTML(디버그, 릴리스 빌드 둘 다)에서 48/48. 콘솔 메시지 0, 외부 요청 0
- http로 띄운 템플릿: 이 작업 환경은 인터넷이 막혀 있어 dagre와 글꼴을 못 받음. 그래서 그래프 3개와 커맨드 머리글 6개가 기준과 다름. 바꾸기 전 템플릿과 `engine.js`를 같은 방식으로 띄워도 같은 9개가 같은 값으로 달라서, 엔진 교체로 생긴 차이는 아님
- 재현성: 두 번 빌드한 `viewer/dist/`의 sha256이 같음. wasm 안에 홈 경로 문자열 없음. `check.sh`가 다시 빌드해 비교함
- `crates/atlas-wasm/tests/session.rs`: 스냅샷마다 레코드 수가 맞는지, synth-small의 모든 비교 쌍에서 표시(`add`, `mod`, `del`)와 이전 본문 참조가 맞는지, 잘못된 키와 범위가 패닉 없이 오류인지

### 크기

| 항목 | 크기 |
|---|---|
| `viewer/dist/atlas.wasm` | 1,226,670 B (이름 섹션을 지우기 전 1,738,891 B) |
| 같은 wasm의 gzip | 399,336 B |
| `viewer/dist/engine.js` | 24,817 B |
| 패킹한 strata HTML | 998 KB (이전 464 KB). 늘어난 부분 대부분이 wasm의 base64 |

### 규모 (56k 합성 데이터, Node에서 wasm 엔진)

함수 56,450개, 커맨드 310개, 커밋 101개(`synth` example, 109MB).

| 동작 | 시간 |
|---|---|
| 불러오기 | 2.4초 |
| 마지막 커밋 비교 | 5.3초 |
| 비교 화면의 합친 스냅샷 | 2.3초 |
| 스냅샷 하나 | 1.4초 |
| 첫 촌수 질의 | 23.0초 (커맨드 310개 각각 최단 경로를 처음 계산) |
| 두 번째 촌수 질의 | 1ms 미만 (캐시) |
| 검색 | 123ms |

- 옛 `engine.js`로 같은 순서를 돌리면 600초 안에 끝나지 않았음
- 네이티브 엔진만 잰 비교는 1.6초(3단계). wasm은 스레드가 없어 커맨드별 영향 계산을 차례로 함

### 남은 문제

- 첫 촌수 질의 23초: 화면에서 함수를 처음 고를 때 걸림. 역방향 탐색 한 번으로 바꿀 수 있음(테스트 선택에 쓴 `Graph::nearest`와 같은 방식). 6단계에서 다룸
- 화면 시작 때 커밋마다 판정을 계산하는 부분(`PER_COMMIT`)은 56k에서 비교 100번이라 위 비교 시간으로 어림하면 9분 정도. 6단계에서 다룸
- 템플릿을 http로 띄우는 방식은 `dist/atlas.wasm`을 따로 받음. 파일로 바로 열면 엔진이 없다는 안내가 나옴

### 바꾼 것

- `atlas-model`: `Snapshot`이 레코드를 참조로 들음. 출처를 주소로 찾고, 스냅샷 만들기에서 복사가 빠짐
- `atlas-engine`: 탐색이 발견 순서를 기록, 합친 스냅샷(`Merged`), 삭제된 엣지를 건너뛰는 `View`, 호출자와 도달 범위, 비교 결과에 건너뛴 테스트와 경로 엣지
- `wasm` 프로필은 `strip = "debuginfo"`: wasm-bindgen이 읽는 `target_features` 섹션을 전체 strip이 지우기 때문
- `tsconfig`에 `ESNext.Disposable`: wasm-bindgen이 만든 타입 선언이 `Symbol.dispose`를 씀
