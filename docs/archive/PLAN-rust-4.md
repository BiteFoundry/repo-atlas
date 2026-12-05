# Rust 전환 4단계 계획: WebAssembly 엔진과 TypeScript 화면

목표: 화면의 계산을 `atlas-engine`을 WebAssembly로 감싼 `atlas-wasm`으로 바꾸고, 화면 코드를 TypeScript와 Solid로 옮긴다. 끝나면 CI의 `repo-atlas diff`와 화면이 같은 Rust 코드로 계산한다.

- 원칙: 화면 동작은 바꾸지 않는다. 2단계에서 쓴 화면 비교 48개 항목이 그대로 통과해야 한다
- 범위 밖: 바이너리 데이터 형식, 미리 계산한 그래프 좌표, 큰 그래프의 Canvas 그리기(6단계). 화면 시작 때 커밋마다 판정을 계산하는 비용도 6단계에서 다룬다

## 1. 두 묶음

| 묶음 | 내용 | 끝난 기준 |
|---|---|---|
| 4-1 엔진 교체 | `atlas-wasm`, `viewer/src/engine.ts`. 지금 템플릿은 그대로 두고 `engine.js` 자리에 wasm 엔진을 넣음 | 정답 파일 확인을 wasm 엔진으로 통과, 화면 비교 48/48, 옛 `engine.js`와 전수 비교 일치. 그 뒤 `engine.js` 삭제 |
| 4-2 화면 이식 | 템플릿의 화면 코드(약 600줄)를 TypeScript와 Solid 컴포넌트로 옮김 | 화면 비교 48/48, `tsc --noEmit` strict 통과, 콘솔 에러 0, 외부 요청 0 |

## 2. 결정

| 항목 | 결정 | 이유 |
|---|---|---|
| wasm 바인딩 | `wasm-bindgen` 0.2.130, 같은 버전의 `wasm-bindgen-cli`, `--target web` | 표준 도구. 접착 JS를 생성해 줌 |
| 경계 형식 | JSON 문자열 | 오가는 값은 결과와 참조 목록이라 작음. 추가 의존성 없이 디버깅이 쉬움 |
| 화면 데이터 | 화면은 읽은 데이터를 그대로 표시에 쓰고, wasm은 "어느 레코드인지" 참조만 돌려줌 (예: 커밋 3의 수정 함수 2번째) | 커밋 재생은 Rust 한 곳에서만 함. 화면이 레코드를 복사하지 않음 |
| 비교 화면의 합친 스냅샷 | 비교 대상 스냅샷에 삭제된 함수와 엣지를 표시해 붙인 것. 지금 `engine.js`의 `U`와 같은 규칙을 Rust 엔진에 넣음 | 검색, 호출자, 도달 범위가 이 스냅샷 위에서 돌기 때문 |
| 묶기 | esbuild 0.28.2. 4-2에서 esbuild-plugin-solid 0.6.0 | 설계 때 정한 도구. 빠르고 설정이 짧음 |
| Solid | solid-js 1.9.19 | 2.0.0은 8일 전에 나옴. 플러그인이 쓰는 컴파일러(babel-preset-solid 1.9)와 맞고, 설계 때 측정도 1.9로 함 |
| TypeScript | 7.0.2, `tsc --noEmit`으로 타입 검사만. 변환은 esbuild | strict 모드 |
| 빌드 결과 | `viewer/dist/`(묶은 JS와 wasm)를 저장소에 넣음. `scripts/build-viewer.sh`가 만들고, `check.sh`가 다시 만들어 같은지 확인 | `cargo install`이 Node와 wasm 도구 없이 됨 |
| 재현성 | wasm 빌드에 `--remap-path-prefix`로 홈과 저장소 경로를 뺌 | 같은 소스면 같은 wasm. 실행 파일에 사용자 경로가 남지 않음 |
| wasm 넣는 방식 | `pack`이 데이터처럼 gzip 후 base64로 HTML에 넣음. 화면은 풀어서 비동기로 초기화 | 오프라인 파일 하나 유지. 템플릿을 http로 띄우면 `dist/`에서 읽음 |
| 남는 TS 계산 | 코드 줄 비교(`lineDiff`)는 화면 표시용이라 TS에 둠 | 정답 파일과 CI가 쓰지 않음 |

## 3. 4-1 작업

1. `atlas-model`: `Snapshot`이 레코드를 복사하지 않고 참조로 들게 바꿈. 참조로 레코드의 출처를 알 수 있고, 스냅샷 만들기도 빨라짐
2. `atlas-engine`: 최단 경로의 발견 순서(화면 트리 순서에 쓰임), 합친 스냅샷과 그 위의 `View`, 삭제 표시 엣지를 건너뛰는 탐색
3. `crates/atlas-wasm`: `Session`(데이터 읽기, 스냅샷 선택, 비교 선택, 최단 경로, 촌수, 호출자, 도달 범위, 검색, 비교 결과)
4. `viewer/src/engine.ts`: wasm 결과를 지금 템플릿이 쓰는 `AtlasEngine` 모양으로 바꿈. 템플릿은 wasm 초기화를 기다린 뒤 시작
5. `scripts/build-viewer.sh`, `pack` 자산 교체, `golden.mjs --check`가 wasm 엔진을 씀
6. 확인 후 `viewer/engine.js` 삭제

## 4. 확인

- 정답 파일: `golden.mjs --check`가 wasm 엔진으로 strata, synth-small 모두 통과
- 전수 비교(지우기 전 한 번): 모든 fixture, 모든 스냅샷과 비교 쌍에서 커맨드별 최단 경로, 함수별 촌수, 호출자, 도달 범위, 검색 질문, 비교 결과를 옛 `engine.js`와 대조
- 화면 비교 48/48, 콘솔 에러 0, 외부 요청 0
- 크기: 패킹한 strata HTML과 wasm 크기를 기록
