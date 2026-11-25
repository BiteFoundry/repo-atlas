# Rust 전환 1, 2단계 구현 계획

작성일 2026-11-25. 대상은 `repo-atlas-mockup`의 현재 상태(뷰어와 데이터 분리 완료, Node 스크립트로 검사와 패킹).

## 0. 목표와 범위

| 단계 | 목표 | 끝났다는 기준 |
|---|---|---|
| 1. 정답 결과 고정 | 지금 JS 엔진이 내는 계산 결과를 언어와 무관한 정답 파일로 고정 | `fixtures/` 아래 정답 파일이 생기고, JS 엔진이 그 파일과 100% 일치하는 테스트가 통과 |
| 2. Rust 기반 | Cargo workspace, `atlas-model`(데이터 읽기, 해시, 스냅샷 재생, 검사), CLI의 `validate`와 `pack` | Rust CLI의 결과가 Node 스크립트 결과와 같고, Node 쪽 `validate.mjs`, `pack.mjs`를 지울 수 있음 |

- 범위 밖: 촌수, diff, 영향 범위 계산의 Rust 이식(3단계), WebAssembly와 TypeScript 화면(4단계), 추출기(5단계)
- 원칙: 1, 2단계 동안 화면과 데이터 형식의 동작은 바꾸지 않는다. 바꾸는 것은 5장의 해시 규칙 하나뿐이고, 바꾸는 시점은 정답 파일을 만들기 전

## 1. 현재 상태 (확인한 것)

- 개발 환경: rustc, cargo 1.99.1, rust-analyzer, clippy, rustfmt 설치됨. Node v24.22.1, git 2.43.0. CPU 8코어, 메모리 31GB
- 프로젝트 폴더는 git 저장소가 아님
- 계산 함수 16개가 `viewer/template.html` 안에 화면 코드와 섞여 있음: `cloneSnap`, `applyChange`, `snapAt`, `bfs`, `chainOf`, `lineDiff`, `fnOps`, `computeDiff`, `shortest`, `reachAll`, `pathTo`, `kinship`, `callersOf`, `nearestCmd`, `tokens`, `search`
- 이 함수들은 전역 `F`, `E`, `CMDS`를 직접 읽고, `computeDiff`는 화면용 한국어 문장(테스트 선택 이유, 규칙 설명)을 결과 안에서 만듦. 그대로는 다른 언어 구현과 비교하기 어려움

## 2. 결정 사항

| 항목 | 결정 | 이유 |
|---|---|---|
| 버전 관리 | 1단계 시작 전에 `git init`, 첫 커밋 | 정답 파일이 바뀌면 diff로 보여야 함 |
| Rust edition, 툴체인 | edition 2024, `rust-toolchain.toml`에 1.99.1 고정 | 팀과 CI에서 같은 컴파일러 |
| crate 구성 | 2단계에서는 `atlas-model`, `atlas-cli` 두 개만 | 빈 crate를 미리 만들지 않음. `atlas-engine` 등은 3단계에서 추가 |
| 순서 보존 | 함수, 엣지, 커맨드는 데이터에 적힌 순서대로 `Vec`이나 `IndexMap`에 보관. `HashMap` 순회 결과를 출력에 쓰지 않음 | JS는 삽입 순서로 순회함. 촌수가 같은 경로 중 어느 것을 고르는지, 검색 동점 순서가 이 순서에 달려 있음 |
| 검사 오류 | 사람용 문장 대신 오류 코드(부록 A)로 비교 | 문장을 고쳐도 테스트가 깨지지 않게 |
| 실행 파일에 넣는 것 | 템플릿, dagre, 글꼴을 `include_bytes!`로 넣음. `--template`으로 바꿔 끼울 수 있게 | 실행 파일 하나만 배포 |
| `unsafe` | 두 crate 모두 `#![forbid(unsafe_code)]` | 견고함 |

## 3. 1단계: 정답 결과 고정

### 3.1 계산 코드를 화면에서 떼어 내기

- `viewer/engine.js` 새로 만듦. 1장의 함수 16개를 옮기고, 전역 대신 스냅샷을 인자로 받게 바꿈
  - 예: `shortest(snap, cmdId)`, `kinship(snap, fnId)`, `computeDiff(history, baseIdx, headIdx)`, `search(snap, query)`
- 결과는 구조화된 값만 돌려줌. 화면 문장은 템플릿 쪽에서 만듦
  - 테스트 선택 이유: `{kind: "call", fn, steps}`, `{kind: "data", group, fn}`, `{kind: "new"}`
  - 판정 규칙: `{id: "deps" | "coupling" | "hub" | "dyn", hit, level, evidence: [...]}`
- 정렬 규칙을 코드 주석과 문서에 명시. 영향 커맨드는 (종류, 촌수, 데이터 순서), 검색은 (점수 내림차순, 데이터 순서)
- `pack.mjs`가 `engine.js`를 템플릿에 인라인. 외부 요청 0 규칙은 그대로
- 완료 확인: 분리 작업 때 쓴 화면 비교(48개 항목)를 다시 돌려 전부 같음

### 3.2 해시 규칙 고치기 (해시 v1 확정)

지금 `hash.mjs`의 정규화는 다음 경우를 틀리게 처리함. 정답 파일로 굳히기 전에 고침.

| 경우 | 지금 | 고친 뒤 |
|---|---|---|
| 중첩 블록 주석 `/* a /* b */ c */` | 첫 `*/`에서 끝나 ` c */`가 코드로 남음 | 중첩 깊이를 셈 |
| 문자 리터럴 `'"'` | 문자열 시작으로 오인해 뒤쪽 코드 전체가 문자열이 됨 | 문자 리터럴과 수명(`'a`)을 구분 |
| raw 문자열 `r#"// x"#` | 안쪽 `//`를 주석으로 지움 | `#` 개수를 맞춰 끝을 찾음 |

- 정규화 규칙: 주석(`//`, `///`, `//!`, 중첩 `/* */`)을 지우고, 문자열과 문자 리터럴은 그대로 두고, 토큰 사이 공백은 없애되 단어 문자 둘 사이에만 공백 하나를 남김. 해시는 SHA-256 앞 16자리(16진수). 자세한 규칙은 DATA-SCHEMA.md 5장
- 문서 주석도 지우므로 문서만 고친 커밋은 "수정"이 아님
- 결과(1-2 완료): 공백 규칙이 바뀌어 예시 데이터의 해시 69개가 모두 새 값이 됨. 어느 함수가 "수정"인지는 그대로라 화면 비교 48/48 동일

### 3.3 정답 파일

```
fixtures/
  strata/atlas-data.json              data/에서 옮김
  strata/golden/snapshots.json        커밋 6개 각각: 커맨드별 도달 함수와 {촌수, 간접 수, 경로}, 함수별 촌수 목록
  strata/golden/diffs.json            가능한 비교 15쌍(기준 < 비교): 바뀐 함수, 엣지 수, 영향 커맨드(경로 포함), 선택·제외 테스트, 규칙, 판정
  strata/golden/search.json           예시 질문 4개 + 추가 질문 16개: 상위 6개 함수와 점수
  hash/cases.json                     정규화 경계 사례 30개 이상: 원문, 정규화 결과, 해시
  validate/<사례>.json + expected.json 부록 A의 오류 코드마다 망가뜨린 데이터 1개 이상과 기대 코드
```

- 생성: `node scripts/golden.mjs`가 `engine.js`를 불러 위 파일을 씀. JSON 키 순서 고정, 끝에 줄바꿈
- 검사: `node scripts/golden.mjs --check`가 다시 계산해 파일과 다르면 실패
- 추가 질문 16개에는 조사 떼기(`삭제하면`, `어디서`)와 영문 대소문자, 숫자, 공백만 있는 질문을 넣음
- 이 시점의 기준 구현은 JS. 3단계에서 Rust 엔진이 정답과 일치하면 기준을 Rust로 넘김

### 3.4 검사기에 오류 코드 붙이기

- `validate.mjs`가 메시지와 함께 부록 A의 코드를 내도록 고침. 2단계 Rust 검사기와 같은 코드 체계
- `fixtures/validate/`의 모든 사례가 기대한 코드를 냄

### 1단계 작업 목록

| # | 작업 | 크기 | 완료 기준 |
|---|---|---|---|
| 1-0 | `git init`, `.gitignore`(target, node_modules, 패킹 결과), 첫 커밋 | 작음 | |
| 1-1 | `engine.js` 분리, 결과 구조화 | 중간 | 화면 비교 48/48 |
| 1-2 | 해시 정규화 고치기, 경계 사례 작성 | 작음 | `hash/cases.json` 통과, 예시 데이터 해시 재확인 |
| 1-3 | `golden.mjs` 생성과 검사 | 중간 | `--check` 통과 |
| 1-4 | 검사기 오류 코드, 망가진 데이터 사례 | 작음 | 모든 코드가 사례 1개 이상 |
| 1-5 | DATA-SCHEMA.md에 해시 규칙, 정렬 규칙, 오류 코드 반영 | 작음 | 문체 스캔 통과 |

## 4. 2단계: Rust 기반

### 4.1 폴더

```
Cargo.toml                    workspace (resolver 3)
rust-toolchain.toml           1.99.1, rustfmt, clippy
crates/
  atlas-model/
    src/lib.rs
    src/schema.rs             serde 타입 (repo-atlas/1 그대로, 모르는 필드는 오류)
    src/hash.rs               정규화와 본문 해시 (3.2 규칙)
    src/history.rs            기준 스냅샷 + 커밋 변경분 재생
    src/validate.rs           부록 A 코드
    tests/golden_hash.rs      fixtures/hash/cases.json
    tests/golden_validate.rs  fixtures/validate/*
  atlas-cli/
    src/main.rs               clap: validate, pack
    src/pack.rs
    tests/cli.rs              실행 파일을 직접 돌려 종료 코드와 출력 확인
viewer/  vendor/  fixtures/  docs/
```

### 4.2 의존성 (2단계 전체)

| crate | 쓰는 곳 | 비고 |
|---|---|---|
| serde, serde_json | 데이터 읽기 | `preserve_order` 기능으로 순서 보존 |
| indexmap | 순서 있는 맵 | |
| sha2 | 본문 해시 | |
| regex | `policy.fullRunPaths` 검사 | JS와 문법이 같은 범위만 허용 (부록 B) |
| thiserror | 오류 타입 | model |
| clap (derive) | 명령줄 | cli |
| flate2, base64 | 패킹 | cli |
| anyhow | 최상위 오류 처리 | cli |

- 개발용: `pretty_assertions`(정답 비교 출력). 그 밖에는 넣지 않음
- 정확한 버전은 `Cargo.lock`에 고정하고 커밋

### 4.3 `atlas-model`

- **schema.rs**: DATA-SCHEMA.md의 필드를 그대로 옮긴 타입. `schema` 값이 `repo-atlas/1`이 아니면 읽기 단계에서 거부
- **hash.rs**: `normalize(code: &str) -> String`, `body_hash(code: &str) -> String`. 문자 단위로 처리하고 줄 끝(CRLF, LF)은 공백으로 취급
- **history.rs**: `History::snapshot(commit_idx) -> Snapshot`. 적용 순서는 DATA-SCHEMA.md 6장 그대로. 3단계 엔진이 이 결과를 받아 씀
- **validate.rs**: `validate(&Atlas) -> Report { errors: Vec<Issue>, warnings: Vec<Issue> }`. `Issue`는 코드, 위치(base 또는 커밋 sha), 대상 id, 사람용 문장. 검사 순서와 내용은 지금 `validate.mjs`와 같음
- 공개 API에 `String` id를 그대로 노출. 정수 번호 변환은 3단계 엔진 안에서 함

### 4.4 `atlas-cli`

```
<bin> validate <atlas-data.json> [--format text|json]
<bin> pack <atlas-data.json> [--out repo-atlas.html] [--encoding gzip|json] [--template file]
```

- 종료 코드: 0 성공, 1 데이터 오류, 2 사용법 오류나 파일 읽기 실패
- `--format json`: CI가 읽을 수 있게 `{stats, errors, warnings}` 출력
- pack 결과는 실행할 때마다 바이트 단위로 같아야 함 (gzip 헤더 시각 0, 압축 수준 고정)
- 실행 파일 이름은 `repo-atlas` (2026-11-25 결정)

### 4.5 Node 구현과 같은지 확인

| 대상 | 비교 방법 |
|---|---|
| 해시 | 경계 사례와 예시 데이터 모든 함수: 값이 같음 |
| validate | `fixtures/validate/` 전 사례: 오류와 경고 코드 목록이 같음 |
| pack | 결과 HTML에서 데이터 부분만 풀어 JSON 값이 같음. 나머지 HTML은 바이트 단위로 같음. gzip 압축 결과 바이트는 구현마다 다를 수 있어 비교하지 않음 |
| 화면 | Rust로 패킹한 파일로 화면 비교 48개 항목, 콘솔 에러 0, 외부 요청 0 |

모두 통과하면 `scripts/validate.mjs`, `scripts/pack.mjs`를 지움. `scripts/lib/hash.mjs`와 `golden.mjs`는 3단계에서 기준 구현이 Rust로 넘어갈 때까지 남김.

### 4.6 품질 장치

- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `node scripts/golden.mjs --check`를 묶은 확인 명령 하나 (`cargo xtask check` 또는 셸 스크립트)
- 해시 정규화에 속성 테스트: 공백을 무작위로 늘리거나 주석을 끼워 넣어도 해시가 같아야 함. 직접 만든 난수 생성기로 하고 외부 crate는 넣지 않음
- 규모 확인용 합성 데이터 생성기(개발용 바이너리): 함수 5.6만 개, 엣지 20만 개, 커밋 100개. 아래 목표치는 아직 재지 않은 제안값

| 항목 | 목표 (제안) |
|---|---|
| validate (합성 데이터) | 3초 이내, 최대 메모리 1GB 이내 |
| pack (합성 데이터) | 10초 이내 |
| 실행 파일 크기 (릴리스, strip) | 10MB 이내 |

### 2단계 작업 목록

| # | 작업 | 크기 | 완료 기준 |
|---|---|---|---|
| 2-1 | workspace, 툴체인 고정, 확인 명령 | 작음 | 빈 crate로 확인 명령 통과 |
| 2-2 | schema.rs, 예시 데이터 읽기, 모르는 필드 거부 | 중간 | 예시 데이터를 읽고 다시 써도 값이 같음 |
| 2-3 | hash.rs와 속성 테스트 | 작음 | 경계 사례, 예시 데이터 해시 일치 |
| 2-4 | history.rs | 작음 | 커밋 6개 스냅샷의 함수, 엣지, 커맨드 수가 `snapshots.json`과 같음 |
| 2-5 | validate.rs | 중간 | 검사 사례 전부 코드 일치 |
| 2-6 | CLI validate, pack, 자산 넣기 | 중간 | 4.5 표 전부 통과 |
| 2-7 | 합성 데이터로 규모 측정 | 작음 | 측정값을 REPORT에 기록 (목표 미달이면 원인과 함께) |
| 2-8 | Node 스크립트 제거, README와 문서 갱신 | 작음 | 문서의 명령이 모두 Rust CLI를 가리킴 |

## 5. 위험과 대응

| 위험 | 대응 |
|---|---|
| JS와 Rust의 순회 순서 차이로 동점 경로나 검색 순서가 달라짐 | 2장 순서 보존 원칙, 3.1 정렬 규칙 명시, 정답 파일에 경로까지 포함 |
| 문자열 길이 기준 차이 (JS는 UTF-16 단위, Rust는 바이트나 문자) | 검색 조사 떼기의 길이 비교를 문자 수로 정의하고, 이모지가 든 질문을 정답 사례에 넣음 |
| 대소문자 변환 차이 (`toLowerCase`와 `to_lowercase`) | 사례에 그리스 문자, 특수 문자 질문을 넣어 확인. 다르면 규칙을 ASCII 소문자화로 좁힘 |
| `policy.fullRunPaths` 정규식 문법 차이 | 부록 B 범위만 허용하고 양쪽 검사기에서 같은 오류 코드로 거부 |
| gzip 결과 바이트 차이 | 4.5처럼 풀어서 비교 |
| 해시 규칙 변경으로 기존 데이터와 어긋남 | 아직 외부 데이터가 없음. 1-2에서 예시 데이터를 다시 계산하고 이후 규칙 변경은 스키마 버전을 올림 |

## 부록 A. 검사 코드

오류
- 형식: `schema_mismatch`, `repo_name_missing`, `crate_duplicate`, `crate_name_missing`, `base_commit_missing`
- 함수: `fn_field_missing`, `fn_line_not_int`, `fn_crate_unknown`, `fn_code_missing`, `fn_hash_mismatch`, `fn_duplicate`
- 엣지: `edge_from_unknown`, `edge_to_unknown`, `edge_kind_invalid`, `edge_conf_invalid`
- 커맨드: `cmd_field_missing`, `cmd_root_unknown`, `cmd_duplicate`, `cmd_none`
- 커밋: `commit_sha_invalid`, `commit_files_invalid`, `delta_fn_add_exists`, `delta_fn_mod_unknown`, `delta_fn_del_unknown`, `delta_edge_del_unknown`, `delta_cmd_add_exists`, `delta_cmd_del_unknown`, `cmd_root_vanished`
- id: `id_numeric` (1단계에서 추가. 숫자로만 된 id는 JS 객체 순서를 바꿔 10장 순서 규칙을 깨뜨림)
- 그 밖: `test_name_missing`, `test_since_unknown`, `test_entry_unknown`, `coupling_fn_unknown`, `policy_regex_invalid`, `ui_start_cmd_unknown`, `ui_start_fn_unknown`

경고
- `fn_symbol_missing`, `fn_summary_missing`, `cmd_reg_missing`, `commit_title_missing`, `test_entry_empty`, `fn_unreachable`

## 부록 B. 정규식 허용 범위

문자 클래스, 수량자(`*`, `+`, `?`, `{n,m}`), 앵커(`^`, `$`), 그룹과 `|`, 이스케이프. 전방탐색, 후방탐색, 역참조, 플래그는 허용하지 않음.

## 부록 C. 시작 전에 정할 것

- **실행 파일 이름**: `repo-atlas`로 결정 (`atlas`는 MongoDB Atlas CLI와 겹침)
- **저장소 위치**: 지금 폴더(`repo-atlas-mockup`)를 그대로 쓰기로 결정
- **라이선스**: vendor의 dagre(MIT)와 글꼴(OFL-1.1) 고지를 어디에 둘지

## 6. 결과 (2026-11-25)

1, 2단계 작업 목록을 모두 마침. 확인 명령은 `scripts/check.sh`.

### 계획과 달라진 점

- 검사 코드 2개 추가: `id_numeric`(1단계), `field_unknown`(2단계). `field_unknown`은 Rust의 모르는 필드 거부와 같은 필드 표를 씀
- 해시 사례 6개 추가: JS와 Rust가 공백과 단어 문자를 다르게 정의하는 문자(U+00A0, U+FEFF, U+0085, 결합 문자, 숫자 문자). Rust 구현은 JS 정의를 따름
- `validate`는 형식 오류를 설명할 수 있도록 JSON 값 위에서 검사하고, 검사를 통과한 뒤에 타입 있는 레코드로 읽음. 검사기가 보지 않는 필드의 타입 오류(예: `keywords`가 문자열)는 타입 있는 읽기에서야 걸림. 3단계에서 검사 코드로 올릴지 정함
- `cargo xtask` 대신 셸 스크립트(`scripts/check.sh`)
- 합성 데이터 생성기는 개발용 바이너리 대신 `atlas-model`의 example

### Node 구현과 같은지 확인 (Node 스크립트를 지우기 전)

| 대상 | 결과 |
|---|---|
| validate | 52개 파일(예시 1, 검사 사례 51) × 텍스트와 JSON 출력: 종료 코드와 출력 바이트 모두 같음 |
| pack | gzip, json 두 방식: 데이터 태그 밖 HTML 바이트 동일, 넣은 데이터 JSON 동일. json 방식은 파일 전체가 바이트 단위로 같음 |
| 화면 | Rust로 패킹한 파일: 화면 비교 48/48, 콘솔 에러 0, 외부 요청 0 |
| 해시 | 사례 49개, 예시 데이터 함수 69개 |

### 규모 측정

합성 데이터: 함수 56,000개, 엣지 201,600개, 커맨드 300개, 커밋 100개, 테스트 2,010개, 90MB. 8코어 클라우드 VM, 릴리스 빌드, `/usr/bin/time`으로 잰 값.

| 항목 | 목표 | Rust | Node (지운 스크립트) |
|---|---|---|---|
| validate | 3초, 1GB 이내 | 2.4초, 435MB | 13.9초, 623MB |
| pack (gzip) | 10초 이내 | 5.4초, 506MB | 18.5초, 918MB |
| 실행 파일 (strip) | 10MB 이내 | 2.9MB | 해당 없음 |

- 처음 Rust 구현은 28.9초로 Node보다 느렸음. 커밋마다 엣지 20만 개를 다시 거르면서 엣지 필드를 해시 조회로 꺼내고 비교할 때마다 문자열을 만들었기 때문. 엣지를 (from, to) 쌍으로 보관하고 지워진 함수가 있을 때만 거르도록 바꿈. 결과는 JS와 같고, 이 경로를 확인하는 검사 사례 2개를 추가함
- pack 시간의 절반은 90MB를 gzip 최고 압축 수준으로 줄이는 데 씀

### 남은 것

- 라이선스 고지 위치 (dagre MIT, 글꼴 OFL-1.1). 실행 파일에 두 자산이 들어가므로 배포 전에 정해야 함
- 3단계: `atlas-engine`(촌수, diff, 영향 범위, 검색)을 Rust로 옮기고 `fixtures/strata/golden` 전체와 맞춤
