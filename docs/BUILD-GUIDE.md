# Repo Atlas 제작 가이드

Rust 저장소를 오프라인 단일 HTML 지도로 만드는 방법과 필요한 재료를 정리한 문서. 화면과 상호작용의 기준은 같은 폴더의 목업 `repo-atlas.html`.

## 1. 결과물 정의

- 네트워크 없이 열리는 HTML 파일 하나. 데이터, 그래프 배치 라이브러리, 폰트를 모두 파일 안에 넣음
- 화면 구성
  - 커맨드 목록: HTTP 라우트, gRPC 메서드, CLI 서브커맨드, 내부 트리거
  - 그래프 지도: 커맨드 범위 / 전체 저장소, crate별 영역, 선택 함수의 경로 강조, 촌수 배지, 미니맵
  - 호출 트리: 갈래별로 펼치고 접기, 조건 라벨, 함수별 코드 펼치기
  - 상태 차트: statechart의 상태와 전이를 같은 그래프 엔진으로 표시, 전이와 구현 함수 연결
  - 함수 상세: 요약, 커맨드별 촌수(직접/간접), 경로, 호출 관계, 코드
  - 질문 검색: 결과마다 가장 가까운 커맨드와 촌수

## 2. 파이프라인

| 단계 | 하는 일 | 방식 | 산출물 |
|---|---|---|---|
| 1. 추출 | 함수 정의, 참조, trait 구현 관계 수집 | 스크립트 (결정론) | graph.raw.json |
| 2. 진입점 탐지 | 외부 커맨드와 등록 위치 찾기 | 프레임워크별 어댑터 + 사람 확인 | entrypoints.json |
| 3. 경계 연결 | 채널, spawn, 네트워크 호출을 엣지로 잇기 | 휴리스틱 + 에이전트 검토 | graph.json |
| 4. 의미 보강 | 요약, 조건 라벨, 예상 질문, statechart 매핑 | LLM + 검증 | enrich.json, trace.json |
| 5. 검색 인덱스 | 렉시컬 인덱스, 선택 시 임베딩 | 스크립트 | search.bin |
| 6. 패킹 | 데이터 압축, 템플릿에 삽입, 라이브러리와 폰트 인라인 | 스크립트 | repo-atlas.html |

### 2.1 추출

- `rust-analyzer scip <저장소>`로 SCIP 인덱스 생성. 타입 추론과 매크로 전개를 거친 정의와 참조가 들어 있음
- 함수 범위는 SCIP 정의의 `enclosing_range`. 참조 위치가 어느 함수 범위 안에 있는지로 호출자(caller)를 정함(가장 안쪽 함수)
- trait 메서드 호출은 trait 선언으로 풀림. rust-analyzer SCIP에는 구현 관계가 없어서, 구현 메서드 심볼(`impl#[타입][Trait]메서드().`)을 trait 이름과 메서드 이름으로 맞춰 구현체마다 dyn 엣지를 추가하고 `conf: "inferred"` 표시
- build.rs가 만든 코드(prost, tonic 생성 코드)는 `cargo check`로 OUT_DIR을 먼저 채워야 인덱스에 들어감
- 조건 라벨: 호출이 if, match arm, `if let` 안에 있으면 syn으로 조건식 원문을 잘라 `cond`에 넣음(`[item.cents > 1_000_000]`). 4단계에서 사람 말로 바꿈
- `repo-atlas build`가 1~3단계를 맡음(`crates/atlas-extract`). 구문 분석은 tree-sitter 대신 syn을 씀: 대상 저장소가 빌드되는 상태가 전제라 오류 허용 파서가 필요 없고, C 빌드가 없음

### 2.2 진입점 탐지

| 종류 | 찾는 방법 |
|---|---|
| axum | `Router::route(경로, get(handler))` 호출, nest와 merge의 경로 접두어 합치기 |
| actix-web | `#[get("/...")]` 같은 속성 매크로, `web::resource` 등록 |
| tonic | 생성된 서비스 trait의 `impl XxxService for` 블록 메서드 |
| clap | derive Subcommand enum과 main의 match 분기 |
| 프로세스 시작 | `fn main`, `#[tokio::main]`, Cargo.toml의 [[bin]] |
| 내부 트리거 | `tokio::spawn` 안의 interval 루프 같은 주기 작업 |
| FFI | `extern "C"`, `#[no_mangle]`, wasm_bindgen |

- 어댑터가 못 찾은 핸들러 후보(pub async fn인데 호출자가 없는 함수)를 목록으로 뽑아 사람이 확인
- 커맨드마다 등록 위치(파일:줄)를 남김
- `repo-atlas build`가 지금 하는 것: axum(`route`, `nest`, `merge`, `layer`, `route_layer`), actix-web(`#[get]` 등의 속성, `route`, `resource`, `scope`, `configure`, `service`, `wrap`), tonic(생성된 `*_server` trait을 구현한 메서드, 생성된 클라이언트 호출의 net 엣지), clap 빌더(`match m.subcommand() { Some(("build", m)) => … }`)와 derive, `#[wasm_bindgen]`, `#[no_mangle]`, 실행 파일 `main`, 주기 작업(spawn한 함수 안의 `interval.tick()`이나 `sleep` 루프를 `TIMER` 커맨드로, 주기가 `Duration` 글자 그대로면 이름 뒤에 붙임)
- 분기 본문이 함수 하나를 부르지 않고 코드를 직접 쓴 경우(문장 여러 개인 블록, 그 자리에서 부르는 클로저)는 핸들러 함수가 없으므로 커맨드를 만들지 않고 보고서의 `inlineHandlers`에 남김. 함수로 빼면 잡힘

### 2.3 경계 연결

- 채널: `Sender<T>::send`를 부르는 함수와 같은 T의 `Receiver<T>::recv` 루프를 가진 함수를 chan 엣지로 연결
- spawn: `tokio::spawn(f(...))`의 대상 async fn으로 spawn 엣지
- 네트워크: 같은 저장소 안의 클라이언트 코드(reqwest URL 패턴, tonic 생성 클라이언트 메서드)를 서버 라우트나 서비스 메서드와 맞춰 net 엣지
- `repo-atlas build`에서는 어떤 호출인지를 호출 이름 위치의 SCIP 심볼로 판단함(`tokio … task/spawn/spawn().`, `tokio … sync/mpsc/…[Sender<T>]send().`, `reqwest … blocking/get().`). 채널의 T는 `send` 인자의 타입 이름(`AuditEvent { … }`, `Message::text(…)`)과 받는 함수의 `Receiver<T>`, `Sender<T>`, `channel::<T>`를 맞춤. URL은 요청하는 함수 안의 문자열에서 경로 부분(`{server}/v1/items` → `/v1/items`)을 라우트와 맞춤. chan과 net은 `conf: "inferred"`
- 공통 유틸(hub): 호출자 수 상위 함수를 hub로 표시. 기준값은 보고서에 남김

### 2.4 의미 보강 (LLM)

- 함수마다 한국어 요약 한두 문장, 예상 질문 2~3개(한/영). 입력은 함수 본문과 직접 호출 관계
- 커맨드 설명 한 줄
- 조건식 원문을 사람 말로 바꾼 라벨
- statechart 매핑: 4장 참고
- 비용을 줄이려면 진입점에서 도달하는 함수부터 처리하고, 도달하지 않는 함수는 모듈 단위 요약만 생성

### 2.5 검색

- 기본: 식별자, 요약, 예상 질문을 묶은 BM25 인덱스. 모델 없이도 한국어 질문이 한국어 요약과 맞물림
- 순위 보정: 진입점 도달 여부, 상위 후보끼리의 그래프 거리
- 선택: 임베딩(int8 또는 binary)과 질의용 소형 모델(ONNX)을 인라인. 영어 소형 모델은 약 30MB, 다국어 소형 모델은 약 120MB 증가

### 2.6 패킹

- atlas-data.json을 gzip 후 base64로 템플릿에 삽입하고 브라우저의 DecompressionStream으로 해제
- 그래프 배치 라이브러리(dagre)와 라틴 글꼴(JetBrains Mono, Space Grotesk)은 base64로 인라인. 한글은 시스템 글꼴 스택 사용
- `repo-atlas pack`이 이 과정을 맡음. 검사를 먼저 돌리고, 오류가 있거나 패킹 후 외부 리소스 태그가 남아 있으면 실패로 처리
- 데이터 형식은 `docs/DATA-SCHEMA.md` (repo-atlas/1). 함수 본문 해시는 `atlas_model::hash::body_hash`를 추출 파이프라인과 같이 씀

### 2.7 히스토리와 설정

- `repo-atlas build <폴더> --last 10`(또는 `--commits A..B`): A를 기준 스냅샷으로 두고, B까지 first-parent 커밋마다 임시 git worktree에서 다시 색인하고 추출함. 앞 스냅샷과 비교해 변경분(DATA-SCHEMA 6장의 `delta`), `git diff --numstat`의 바뀐 파일, 테스트가 추가된 커밋(`since`)을 씀. 중간에 빠졌다가 다시 들어온 테스트는 다시 들어온 커밋이 `since`
- 변경분의 `removed`(함수 id, 엣지 from과 to, 커맨드 id)는 정렬해서 씀. 그래서 변경분은 앞 스냅샷에 무엇이 있는지로만 정해지고 레코드 순서와는 상관없음
- 함수 레코드는 통째로 비교함. 본문은 그대로이고 줄 번호만 바뀐 함수도 `modified`에 들어가고, 화면과 `diff`는 해시가 바뀐 것만 변경으로 셈
- 커밋마다 색인하므로 시간은 커밋 수에 비례함. CI에서는 처음 한 번 `--commits`나 `--last`로 만들고, 그 뒤로는 `--append`로 새 커밋만 붙임
- `repo-atlas build <폴더> --append atlas-data.json [--to <커밋>] [--out <파일>]`: 데이터의 마지막 커밋 뒤부터 `--to`(기본 HEAD)까지 first-parent 커밋만 색인해 커밋으로 더함. 앞 스냅샷은 데이터의 변경분을 다시 적용해 얻으므로 마지막 커밋을 다시 색인하지 않음. `--out`이 없으면 그 파일을 고쳐 씀(다 만든 뒤 한 번에 씀)
  - 결과는 같은 범위를 `--commits`로 한 번에 만든 것과 바이트 단위로 같음(`crates/atlas-cli/tests/cli.rs`의 `append_gives_the_same_bytes_as_one_full_build`)
  - 거부(종료 코드 2, 파일은 그대로): 데이터에 커밋 히스토리가 없음, 데이터 검사 오류, 마지막 커밋을 저장소에서 못 찾음, 마지막 커밋이 끝 커밋의 조상이 아님(rebase, force push, 다른 브랜치), 조상이지만 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). 검사 오류가 아니면 처음부터 `--commits`로 다시 만들면 됨
  - 새 커밋이 없으면(마지막 커밋이 끝 커밋과 같음) 오류가 아님. "새 커밋 없음"을 보이고 종료 코드 0. 데이터는 그대로 두고, `--out`이 다른 파일이면 그대로 복사함
  - `--commits`, `--last`, `--scip`과 함께 쓸 수 없음. 저장소 이름, `policy`, `couplings`, `ui`, 기준 스냅샷은 기존 데이터의 것을 그대로 둠. `atlas.toml`을 바꿨으면 `--commits`로 다시 만듦
  - 짧은 sha의 길이는 git이 저장소 크기에 맞춰 정함. 저장소가 커져 길이가 바뀌면 붙인 커밋만 긴 sha가 됨(검사와 `diff`에는 문제없음)
- `atlas.toml`(선택): 추출이 스스로 알 수 없는 것을 적음. `[repo]` 이름과 배지, `exclude` 경로 접두어, `[policy]` 전체 실행 규칙, `[[couplings]]` 호출 그래프에 안 보이는 데이터 결합, `[[commands]]` 어댑터가 못 찾는 진입점(주기 작업 등), `[ui]` 시작 커맨드와 예시 질문. 모르는 키는 오류. 형식은 `crates/atlas-extract/src/config.rs` 맨 위 주석
- 히스토리를 만들 때 `atlas.toml`은 커밋마다 읽지 않고 지금 폴더의 것 하나를 모든 스냅샷에 씀

## 3. 1.2M줄 규모 대응

| 항목 | 추정치 | 근거 |
|---|---|---|
| 함수 수 | 약 5.6만 | crates.io 소스 569만 줄 측정: 1천 줄당 함수 약 47개 |
| 소스 원본 | 약 43MB | 줄당 평균 36바이트 |
| 소스 gzip | 약 7MB (base64 후 약 10MB) | 같은 표본의 gzip 압축률 6배 |
| 그래프와 심볼 | 5~10MB | 추정 |
| 요약과 예상 질문 | 5~10MB | 추정 |

- 전체 저장소 그래프는 함수 단위로 그리지 않음. crate, 모듈, 함수 순서로 접고 펼치는 방식(semantic zoom)
- 커맨드별 그래프 레이아웃은 빌드 때 미리 계산해서 좌표로 저장. 브라우저에서는 배치 계산 없이 그리기만 함
- 한 커맨드의 도달 함수가 400개를 넘으면 hub를 접고 깊이로 자른 뒤 펼치기로 이어감
- 소스는 함수를 펼칠 때만 해제하고 렌더링

## 4. statechart 연결

- 입력: pstack statechart 스킬 산출물 (`SPEC.tla`, `view.mjs`, `graph.dot`, `chart.mmd`, `report.md`)
- 조인 키는 TLA+ action 이름. graph.dot의 엣지 라벨과 .tla 정의에 그대로 남아 있음. chart.mmd의 라벨은 독자 언어라서 view.mjs의 step()으로 action을 되찾음
- trace.json 형식
  - action → 구현 함수 심볼 목록
  - 상태 변수 → 그 상태를 담는 필드나 enum
  - INVARIANT → 그 규칙을 지키는 검사 함수나 테스트
- 화면
  - 상태 차트 탭: 상태와 전이를 dagre로 그림. Mermaid 라이브러리(수 MB)가 필요 없어 오프라인 용량을 아낌
  - 전이를 누르면 구현 함수가 그래프 지도에서 강조됨
  - 함수 상세에 "이 함수가 구현하는 전이" 표시
  - report.md의 버그 경로를 차트와 그래프 지도에 함께 강조
- 검증: action마다 구현 함수가 실제로 커맨드 경로 안에 있는지 촌수 계산으로 확인. 매핑 안 된 action, 경로 밖 action을 목록으로 보고

## 5. 재료 체크리스트

| 재료 | 준비 주체 | 비고 |
|---|---|---|
| 대상 저장소 (빌드 가능 상태) | 사용자 | `cargo check --all-targets` 통과, 커밋 해시 고정 |
| 사용 프레임워크 목록 | 사용자 | 진입점 어댑터 선택에 필요 |
| rust-analyzer (scip 서브커맨드) | 에이전트 설치 | 1.2M줄이면 메모리 수 GB 필요 |
| SCIP 파서 (scip CLI 또는 protobuf 바인딩) | 에이전트 설치 | |
| syn (`crates/atlas-extract`의 의존성) | 이 저장소 | 조건식, 진입점 등록, spawn과 채널 인자 추출. 함수 범위는 SCIP에서 옴 |
| statechart 산출물과 trace.json | 사용자 + 에이전트 | trace.json 초안은 에이전트, 확정은 사람 |
| LLM 접근 | 사용자 | 요약, 예상 질문, 매핑 초안 |
| 검증 질문 세트 30~50개와 정답 위치 | 사용자 | 검색 품질을 잴 유일한 기준. 가장 먼저 준비 권장 |
| 뷰어 템플릿, vendor, `repo-atlas` 실행 파일 | 이 저장소 | `viewer/template.html`은 데이터 없이 atlas-data만 읽음. 형식은 `docs/DATA-SCHEMA.md` |
| (선택) 임베딩 모델 ONNX와 런타임 | 에이전트 | 한국어 질문이 많으면 다국어 모델 |
| 헤드리스 브라우저 | 에이전트 | 오프라인 렌더링 검증 |

## 6. 품질 기준 (제안 목표)

- 진입점: 라우터 정의와 CLI help 대비 누락 0
- 호출 엣지: 무작위 50개 수동 확인 정확도 95% 이상
- 미해결 호출 비율과 inferred 엣지 비율을 보고서에 명시
- 질문 세트 top-5 적중률 80% 이상
- 네트워크 차단 상태에서 콘솔 에러 0, 외부 요청 0
- 로컬에서 첫 화면 3초 이내, 노드 클릭 반응 100ms 이내

## 7. 실제 저장소 감시

공개 Rust 저장소 몇 개를 고정한 커밋에서 `repo-atlas build`로 돌리고, 수치를 기준과 비교한다. 커밋이 고정되어 있으므로 수치가 바뀌면 추출기(어댑터, 엣지 규칙, 테스트 찾기)나 툴체인이 바뀐 것이다.

| 파일 | 내용 |
|---|---|
| `watch/targets.json` | 대상 목록(이름, 저장소 주소, 40자리 커밋, cargo workspace 폴더, 보는 어댑터)과 허용 범위 |
| `watch/baseline.json` | 대상마다 기준 커밋, 기준을 만든 도구(repo-atlas 커밋, 툴체인, rust-analyzer), 수치, 커맨드 id 목록 |
| `scripts/watch.mjs` | 받기, 색인, 비교. Node만 씀(npm 패키지 없음) |
| `.github/workflows/watch.yml` | 월요일 04:23 UTC와 손으로 돌리는 CI 작업 |

### 7.1 대상

| 이름 | 저장소 | 커밋 | 폴더 | 보는 것 |
|---|---|---|---|---|
| mdbook | rust-lang/mdBook | `cca0f83` (2026-11-10) | `.` | clap 빌더, axum 인라인 핸들러, spawn, 채널 |
| rust-playground | rust-lang/rust-playground | `6e39b19` (2026-10-28) | `ui` | axum 라우트 17개, 미들웨어, spawn |
| tokio-console | tokio-rs/console | `b59758e` (2026-08-07) | `.` | tonic 서비스 메서드 5개, gRPC 클라이언트 `net` 엣지 |
| rustypaste | orhun/rustypaste | `f7e20aa` (2026-11-09) | `.` | actix-web 속성 라우트, 미들웨어 |

- 커밋은 2026-11-11 이전 것으로 고정함. 대상 저장소의 의존성은 그 저장소의 `Cargo.lock`을 그대로 쓰고, 이 저장소의 2주 규칙은 적용하지 않음
- 대상을 더하려면 `targets.json`에 항목을 넣고 `--only <이름> --update`로 그 대상의 기준만 만듦. 색인이 몇 분 안에 끝나는 크기가 좋음

### 7.2 돌리기

```
cargo build --release -p atlas-cli
node scripts/watch.mjs                        # 전부. 저장소는 ~/.cache/repo-atlas-watch 아래에 받음
node scripts/watch.mjs --only mdbook --all    # 하나만, 같은 항목도 표에 보임
node scripts/watch.mjs --commit mdbook=<sha>  # 이번만 다른 커밋으로
node scripts/watch.mjs --update               # 기준 수치를 이번 결과로 고쳐 씀
```

대상마다 하는 일:

1. 받기: 작업 폴더(`--work`, 기본 `$XDG_CACHE_HOME/repo-atlas-watch`)의 `repos/<이름>`에 빈 저장소를 만들고 `git fetch --depth 1`로 그 커밋만 받음. 이미 있으면 받지 않고 checkout만 함
2. 의존성: `cargo fetch --locked`. 대상 저장소의 `target/`은 지우지 않아 두 번째부터 빌드 스크립트와 proc-macro를 다시 빌드하지 않음
3. 색인과 추출: `repo-atlas build <폴더> --report`. 툴체인은 이 저장소 `rust-toolchain.toml`의 channel을 `RUSTUP_TOOLCHAIN`으로 줘서, 대상 저장소의 툴체인 파일 대신 씀(`--toolchain`으로 바꿈)
4. 검사: `repo-atlas validate --format json`으로 경고를 코드별로 셈

- cargo와 git은 `CARGO_HTTP_USER_AGENT="repo-atlas-build (generic client)"`로 돎
- 작업 폴더나 결과 폴더가 이 저장소 안이면 시작하지 않음(종료 2). 대상 저장소의 코드가 커밋되지 않게 하려는 것
- `--reuse`: 결과 폴더에 같은 커밋으로 만든 데이터와 보고서가 있으면 색인하지 않고 비교만 함. 허용 범위를 고쳐 볼 때 씀

### 7.3 수치와 허용 범위

| 키 | 출처 |
|---|---|
| `files`, `functions`, `edges.<종류>`, `inferredEdges`, `commands`, `tests`, `testsWithoutEntry`, `summaryMissing`, `traitDeclarations`, `hubThreshold` | `build --report` |
| `hubs`, `unreadable`, `unparsed`, `handlerCandidates`, `configMissingRoots`, `adapters.unmatchedRequests`, `adapters.inlineHandlers` | 보고서 목록의 길이 |
| `adapters.routes`, `adapters.rpcs`, `adapters.subcommands`, `adapters.exports`, `adapters.unknownMessages` | 보고서 `adapters` |
| `commandGroups.<묶음>`, `testKinds.<종류>`, `condEdges`(조건이 붙은 엣지) | 데이터에서 셈 |
| `validate.errors`, `validate.warnings.<코드>` | `validate --format json` |
| `commandIds` | 기준과 지금의 커맨드 id 집합에서 더해지고 빠진 수 |

- 걸린 시간은 수치에 넣지 않음(부하에 따라 바뀜). 표에만 보임
- 허용 범위는 `targets.json`의 `thresholds`. 키 그대로인 항목이 먼저, 없으면 `edges.*`처럼 `*`로 끝나는 것 중 가장 긴 것, 그것도 없으면 0. 대상 항목에 `thresholds`를 두면 그 대상만 덮어씀
- 차이의 절댓값이 `abs` 이하이거나 기준값의 `rel` 배 이하이면 "허용", 넘으면 "바뀜". 지금 값: 커맨드, 커맨드 묶음, 커맨드 id, 어댑터, 테스트, 검사 오류, 공통 유틸 기준은 0. 엣지는 3 또는 1%, 나머지는 2 또는 1%
- 기준을 만든 커밋과 지금 커밋이 다르면 그것도 "바뀜" 한 줄로 셈
- 종료 코드: 0 모두 기준 안, 1 바뀐 대상이 있음, 2 오류(받기, 의존성, 빌드 실패, 기준 수치 없음, 잘못된 인자). 오류와 바뀜이 함께 있으면 2

### 7.4 결과와 기준 고치기

- 화면에는 대상마다 같지 않은 항목의 표(항목, 키, 기준, 지금, 차이, 허용, 판정), 더해지거나 빠진 커맨드 id, 대상별 요약, 단계별 시간(받기, 의존성, 색인, 추출, build 전체)이 나옴
- 결과 폴더(`--out`, 기본 `<work>/out`): `watch-report.md`(같은 표), `watch-report.json`(수치와 시간 전부), 대상마다 데이터 `<이름>.json`, 보고서 `<이름>.report.json`, 명령 기록 `<이름>.log`. CI는 `watch-report.md`를 작업 요약에도 붙이고, 데이터 JSON(대상 코드가 들어 있음)은 빼고 올림
- 추출기를 일부러 바꾼 커밋에서는 `--update`로 기준을 다시 쓰고, `watch/baseline.json`의 바뀐 수치마다 이유를 그 커밋의 결과 문서에 씀
