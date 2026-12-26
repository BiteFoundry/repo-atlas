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
- 일반화 코드의 dyn 엣지는 타입이 허락하는 구현으로만 넓힘(`crates/atlas-extract/src/generic.rs`). rust-analyzer는 받는 값의 타입이 구체 타입이면 호출을 구현 메서드로 풀고, 타입 매개변수나 trait 객체일 때만 trait 선언에 남김. 그래서 trait 선언으로 남은 호출마다 받는 값의 타입을 따라가 그 매개변수가 될 수 있는 타입을 셈
  - 타입 매개변수(함수, `impl`, 타입 정의의 `<T>`, 인자 자리의 `impl Trait`)마다 그 자리에 들어오는 타입의 집합을 둠. 집합은 부르는 곳에서 얻음: 받는 값(자동 참조와 역참조 포함), 인자, turbofish(`f::<T>()`), 경로 앞부분의 타입 인자(`Holder::<Square>::run`). 값의 타입은 SCIP의 지역 변수와 필드 서명(`let x: Holder<Square>`, `item: T`)과 함수가 선언한 반환 타입에서 읽음
  - 전달용 구현(`impl<T: Tr> Tr for &T`, `for Arc<T>`)도 같은 방식으로 셈. dyn 자리에서 고른 구현의 self 타입(`Arc<T>`)을 받는 값의 타입(`Arc<TaskStats>`)과 맞춰 그 구현의 `T`에 넣음. 집합이 더 바뀌지 않을 때까지 되풀이함(200회까지, 넘으면 좁히지 않음)
  - 고르는 법: 받는 값의 타입에서 참조 한 겹을 벗기고, 그 trait의 구현이 있는 타입이나 매개변수가 나올 때까지 `&`, `Box`, `Arc`, `Rc` 안으로 들어감. 매개변수면 집합의 타입마다, 구체 타입이면 그 타입으로 self 타입이 맞는 구현만 남김. 구현은 trait 이름이 아니라 trait 심볼로 찾음(uv에는 이름이 같은 trait이 여럿 있음). 좁히기는 엣지를 빼기만 하고 더하지 않음
  - 모르면 모두 잇는 쪽으로 둠: `dyn Trait` 값, 부르는 곳이 하나도 보이지 않는 매개변수, 매크로 안이나 함수 값으로만 불리는 함수, 저장소 밖 trait의 구현 메서드(`Iterator::next`처럼 표준 라이브러리가 부름), 연관 타입(`T::Item`), 타입을 읽지 못한 식(구조체 리터럴, 클로저 반환값), 집합이 24개를 넘거나 타입이 6겹보다 깊을 때. 구체 타입인데 그 trait의 구현이 하나도 맞지 않으면 그 자리는 좁히지 않음
  - 닫힌 세계로 봄: 저장소 안의 부르는 곳(시험 코드 포함)만 셈. 라이브러리의 공개 함수를 저장소 밖에서 다른 타입으로 부를 수 있다는 것은 세지 않음
- `f(x)?`는 `From::from`으로 오류를 바꾸지만 SCIP에는 그 호출의 참조가 없음(`crates/atlas-extract/src/convert.rs`). 다음이 모두 맞으면 `?`가 있는 함수에서 workspace의 `impl From<E0> for E`가 정의한 `from`으로 call 엣지를 잇고 `conf: "inferred"` 표시: `?` 바로 앞이 함수나 메서드 호출(`.await` 포함)이고 그 함수가 workspace 함수이며 `-> Result<_, E0>`(표준 `Result`)로 선언됨, `?`가 든 함수가 `-> Result<_, E>`로 선언됨, `?`가 클로저나 `async` 블록 안이 아님, E0과 E와 구현의 두 타입이 이름이 아니라 인덱스의 같은 심볼(`use … as ResolveError` 별칭도 같은 심볼). 타입 인자가 있는 오류 타입, `Result` 별칭(`anyhow::Result<T>`), `Box<E>`, `.into()`는 세지 않음. `.into()`는 저장소 밖의 포괄 구현(`anyhow::Error`)이 많아 타입만으로 정하기 어려움
- build.rs가 만든 코드(prost, tonic 생성 코드)는 `cargo check`로 OUT_DIR을 먼저 채워야 인덱스에 들어감. rust-analyzer가 색인 전에 빌드 스크립트와 proc-macro를 이 `cargo check`로 빌드함
- SCIP 캐시(`crates/atlas-cli/src/scip_cache.rs`): 환경 변수 `REPO_ATLAS_SCIP_CACHE`에 폴더를 주면(`1`이면 임시 폴더의 `repo-atlas-scip-cache`) `rust-analyzer scip` 결과를 gzip으로 두고, 키가 같으면 색인하지 않고 다시 씀. 키는 캐시 형식, rust-analyzer 명령과 `--version`, `rustc -vV`, feature 설정, git 트리와 workspace 위치, `Cargo.lock`, 적용되는 cargo 설정 파일, `CARGO*`와 `RUST*` 환경 변수, 무시된 `.rs`, `.toml`, `.lock` 파일. 바뀐 파일이나 추적하지 않는 파일이 있거나, `Cargo.lock`이 없거나, workspace 밖 path 패키지가 있거나, 명령이 `rust-analyzer`나 `rustup run <툴체인> rust-analyzer`가 아니면 쓰지 않고 전처럼 색인함. 기본은 꺼 둠: rust-analyzer는 빌드 스크립트가 실패해도 알리지 않고 색인해서, 그때 만든 색인이 원인이 사라진 뒤에도 쓰일 수 있음. 빌드 스크립트가 읽는 시스템 상태와 무시된 폴더 안의 `.rs`는 키에 없음
- rust-analyzer는 옵션이 없으면 기본 feature로 색인함. 기본이 아닌 feature 아래 코드(`#[cfg(feature = "…")]`)는 분석하지 않아 그 안의 호출에 심볼이 없고 함수도 없음. 켜려면 `build --features`(2.7). 꺼진 `#[cfg]` 아래 코드에도 rust-analyzer가 참조를 남기는 곳이 있음(꺼진 중첩 함수의 본문, 꺼진 match arm). 그 참조로는 엣지를 잇지 않음: 참조 위치의 `#[cfg]`를 그 패키지의 feature와 색인한 target으로 평가해 꺼진 것이 확실할 때만 빼고, 값을 알 수 없으면 이음. `if cfg!(…)`의 거짓 가지는 조건 라벨과 함께 그대로 이음
- 한 패키지의 target(라이브러리, 실행 파일)끼리는 rust-analyzer가 같은 경로의 항목에 같은 심볼을 씀(uv의 `crates/uv/src/lib.rs`의 `main`과 `src/bin/uv.rs`의 `main`). 심볼 하나에 정의가 여러 target에 있으면 참조가 있는 파일의 target(그 target의 루트 파일이거나 루트 파일의 모듈 폴더 안: `src/lib.rs`는 `src/`, `src/bin/uv.rs`는 `src/bin/uv/`)으로 고름. 라이브러리 코드는 라이브러리의 정의만, 실행 파일 코드는 자기 정의와 라이브러리의 정의만 닿음. 둘 다 있으면 경로가 라이브러리 이름으로 시작할 때(`uv::main(…)`, `use uv::main as uv_main;` 뒤의 `uv_main(…)`)와 자기 정의가 부르는 함수 자신일 때 라이브러리 쪽. 그 밖에는 전처럼 같은 파일, 같은 폴더에 가까운 정의. 한 파일의 서로 다른 함수 안에 선언한 같은 이름의 함수(ripgrep `pathutil.rs`의 `fn imp` 넷)에도 rust-analyzer가 같은 심볼을 씀. 그때는 참조를 감싼 함수 안에 선언된 정의 가운데 가장 안쪽 것으로 고름
- 라이브러리가 부르는 구현: 저장소 밖 trait의 구현 메서드(`impl Display for Key`의 `fmt`, `impl From<E> for Error`의 `from`)에 `libTrait`으로 trait 경로를 적음(DATA-SCHEMA 3장). 그런 함수는 표준 라이브러리나 serde 같은 바깥 코드가 부르므로, 어느 커맨드에서도 닿지 않아도 쓰이지 않는 함수가 아님. validate, 화면, 터미널 앱은 닿지 않는 함수를 이것과 나머지로 나눠 보임. `#[serde(skip_serializing_if = "is_zero")]`처럼 serde 속성이 문자열로 적은 함수도 derive가 만든 구현이 부르므로 같이 셈(`serde::Serialize`, `serde::Deserialize`, DATA-SCHEMA 3장). 저장소 코드가 그 구현의 값을 바깥 trait에 넘기는 곳이 보이면 아래 되부름 엣지로 이음
- 되부름(`crates/atlas-extract/src/callback.rs`): 바깥 trait은 저장소 타입이 구현한 메서드를 되부름. `syn`의 `Visit::visit_file`은 나무를 돌며 방문자의 `visit_*`를, `Iterator::sum`은 `next`를, `fmt::write`는 `fmt::Write::write_str`을 부름. rust-analyzer는 이 호출을 라이브러리의 기본 메서드나 그 trait 모듈의 함수(`syn::visit::visit_expr_call(self, e)`)로 풀어서 참조가 저장소 밖으로 나가고 돌아오는 엣지가 없음. 그래서 다음 호출에서 그 구현의 메서드마다 dyn 엣지를 잇고 `conf: "inferred"` 표시: 저장소 밖 trait의 메서드나 그 trait을 선언한 모듈의 함수를 부르고, 받는 값(모듈 함수와 trait 경로 호출은 첫 인자)이 그 trait을 구현한 저장소 타입의 값일 때. 라이브러리가 그 가운데 어느 메서드를 어떤 차례로 부르는지는 인덱스에 없어서 구현의 메서드를 모두 이음
  - 값의 타입은 SCIP의 지역 변수와 매개변수 서명(`let mut v: Walker<'_>`), `self`는 둘러싼 `impl`, 구조체 리터럴(`V { .. }`)에서 읽음. 호출 결과처럼 타입을 읽지 못한 값과 이름이 범위 안 타입 매개변수인 값은 잇지 않음
  - 타입은 이름이 아니라 심볼로 가림: 그 이름의 저장소 타입 가운데 부르는 파일이 이름을 적은(`use`, 생성자, `impl` 머리) 것 하나. 없거나 둘 이상이면 잇지 않음(qdrant에는 `Iter`라는 타입이 여럿 있음)
  - trait 경로 호출(`Visit::visit_file(&mut v, ..)`)은 경로가 그 trait 자신이고 구현의 같은 이름 메서드가 `self`를 받을 때만 첫 인자를 받는 값으로 봄. `E::from(x)`, `From::from(x)`은 잇지 않음
  - 같은 구현 안에서 부르는 곳(방문자의 `visit_*`가 아래로 계속 내려가는 `visit::visit_expr(self, e)`)은 잇지 않음. 걷기를 시작한 곳에서 이미 닿음
- MIR 직접 호출: 컴파일러가 내보낸 stable MIR의 `Call` 종결자를 읽음. 호출자와 워크스페이스의 피호출자를 각각 하나로 특정할 수 있고 두 함수 사이에 엣지가 없으면 `via: "MIR call"`인 call 엣지를 조건 없이 이음. 실행이 추론됐거나 실행 증거가 없는 클로저 안에서만 확인한 호출 쌍은 감싼 함수에 `conf: "inferred"`로 이음. 기존 엣지가 있거나 호출 대상을 하나로 정할 수 없거나 버려짐이 증명된 지연 어댑터에 넘긴 클로저 본문이면 잇지 않음. 직접 호출의 새 형태는 규칙을 추가하지 않고 이 패스가 받음
- 조건 라벨: 호출이 if, match arm, `if let` 안에 있으면 syn으로 조건식 원문을 잘라 `cond`에 넣음(`[item.cents > 1_000_000]`). 같은 호출자·대상에 지점이 여럿이면 모든 지점의 조건이 같을 때만 라벨을 남기고, 서로 다른 조건·무조건 호출 혼합·축약으로 구별할 수 없는 경우에는 생략함. 4단계에서 사람 말로 바꿈
- `repo-atlas build`가 1~3단계를 맡음(`crates/atlas-extract`). 구문 분석은 tree-sitter 대신 syn을 씀: 대상 저장소가 빌드되는 상태가 전제라 오류 허용 파서가 필요 없고, C 빌드가 없음

### 2.2 진입점 탐지

| 종류 | 찾는 방법 |
|---|---|
| axum | `Router::route(경로, get(handler))` 호출, nest와 merge의 경로 접두어 합치기 |
| actix-web | `#[get("/...")]` 같은 속성 매크로, `web::resource` 등록 |
| tonic | 생성된 서비스 trait의 `impl XxxService for` 블록 메서드 |
| clap | derive Subcommand enum, 빌더의 `Command::new` 정의, 그것으로 나누는 match 분기 |
| 프로세스 시작 | `fn main`, `#[tokio::main]`, Cargo.toml의 [[bin]] |
| 내부 트리거 | `tokio::spawn` 안의 interval 루프 같은 주기 작업 |
| FFI | `extern "C"`, `#[no_mangle]`, wasm_bindgen |
| MCP 서버 | 직접 만든 JSON-RPC 서버의 `"tools/call"` 분기(또는 `#[serde(tag = "method")]` enum의 `tools/call` variant 분기)에서 도구 이름으로 나누는 `match`, rmcp의 `#[tool_router]` impl 안 `#[tool]` 메서드, 손으로 만든 rmcp 라우트(`ToolRoute::new_dyn`, `with_route`, `with_async_tool::<T>()`) |

- 어댑터가 못 찾은 핸들러 후보(pub async fn인데 호출자가 없는 함수)를 목록으로 뽑아 사람이 확인
- 커맨드마다 등록 위치(파일:줄)를 남김
- `repo-atlas build`가 지금 하는 것: axum(`route`, `nest`, `merge`, `layer`, `route_layer`), actix-web(`#[get]` 등의 속성, `route`, `resource`, `scope`, `configure`, `service`, `wrap`), tonic(생성된 `*_server` trait을 구현한 메서드, 생성된 클라이언트 호출의 net 엣지), clap 빌더(`match m.subcommand() { Some(("build", m)) => … }`, `if let Some(m) = m.subcommand_matches("build")`)와 derive, `#[wasm_bindgen]`, `#[no_mangle]`, 실행 파일 `main`, 주기 작업(spawn한 함수 안의 `interval.tick()`이나 `sleep` 루프를 `TIMER` 커맨드로, 주기가 `Duration` 글자 그대로면 이름 뒤에 붙임)
  - axum `route`의 둘째 인자가 저장소 함수로 메서드 라우터를 만들면(`get_or_post(meta_crates)`, 그 함수 본문이 `get(h).post(h)`) 그 함수 본문의 메서드가 동사, `route`에 적은 함수가 핸들러
  - clap derive의 분기는 `Some(Cmd::Gen)`, `Ok(…)`처럼 감싼 패턴과 `impl Cmd` 안의 `Self::Gen`도 봄
  - clap derive의 enum은 `#[derive(Subcommand)]`와 `#[derive(Parser)]`. `#[command(external_subcommand)]` variant는 이름이 정해지지 않아 뺌. variant 이름은 `#[command(name = "…")]`이 있으면 그것, 없으면 enum의 `#[command(rename_all = "…")]`(`snake_case`, `camelCase` 등 clap의 이름) 아니면 clap처럼 kebab-case로 바꾸고 대문자가 이어지면 한 낱말로 봄(`GenerateJSONSchema`는 `generate-json-schema`). 별칭(`alias`, `visible_alias`)은 이름을 바꾸지 않고 커맨드를 더 만들지 않음
  - 패턴 안의 경로를 바깥부터 모두 봄. `Commands::Pip(PipNamespace { command: PipCommand::Install(args) })`는 `uv pip install`. or 패턴(`A(x) | B(x)`)과 `v @ (…)`는 갈래마다 커맨드 하나. enum이 다른 패키지에 있으면(uv의 `uv-cli`) 패턴의 variant 자리 SCIP 심볼로 그 패키지의 enum을 찾음. `#[command(flatten)]` variant는 이름을 더하지 않음(그 enum의 variant는 위 단계의 서브커맨드)
  - 커맨드 이름은 실행 파일부터 위 단계 이름을 모두 넣은 전체 경로. `#[derive(Parser)]` 타입(`#[command(subcommand)]` 필드가 있는 struct, Parser enum)에서 시작해 enum과 enum을 잇는 나무를 만듦. variant가 아래 enum을 품는 길은 `#[command(subcommand)]`나 `#[command(flatten)]` 필드의 타입, 튜플 variant의 타입이고, 그 타입이 `Args` struct이면(`Store(StoreArgs)`) 그 struct의 `#[command(subcommand)]` 필드. `Box`, `Option`, `Arc`, `Rc`는 벗김. 그래서 다른 함수에 있는 `match`(`fn dispatch_wiki(c: WikiCommand) { match c { WikiCommand::View { .. } => … } }`)도 `atlassian wiki view`가 됨. 분기를 둘러싼 분기가 있으면 그 분기가 고른 variant의 enum에서 시작함
  - 같은 enum을 여러 곳에서 쓰면(`SitesCommand`가 두 커맨드 줄 아래, flatten한 enum이 최상위와 `page` 아래) 나무에서 그 enum까지 가는 길마다 커맨드 하나. 핸들러와 등록 위치는 같음. 한 enum에 길은 64개까지
  - 한 패키지에 이름(`#[command(name)]`)이 서로 다른 Parser가 둘 이상이면(argv[0]로 고르는 `atlassian`과 `confluence`) 길은 그 이름으로 시작함. 아니면 분기가 있는 파일의 실행 파일 이름. 어느 Parser에서도 닿지 않는 enum은 전처럼 실행 파일 이름과 둘러싼 분기, 패턴의 이름
  - 서브커맨드가 `Option<Commands>`여서 `match`에 `None` 분기가 있고 형제 `Some(…)` 분기가 맨 위 `Subcommand` enum을 고르면, `None` 분기 안에 저장소 함수 호출이 하나 이상일 때 그 분기도 `CLI` 커맨드로 만듦(이름은 실행 파일 또는 위 Parser 이름, 핸들러와 인라인 판정은 같은 분기 규칙, 설명은 `#[derive(Parser)]`의 `about`이나 없으면 핸들러 문서 주석의 첫 문장). `None => {}`나 `None => Ok(())`처럼 저장소 호출이 없는 분기는 건너뜀
  - 실행 파일(`[[bin]]`) 커맨드는 `bin:<이름>`으로 만들고 그룹은 `실행 파일`. 다만 `required-features` 중 패키지 `default` feature(재귀 펼침)로 켜지지 않는 feature가 있고 시험 코드에서 `CARGO_BIN_EXE_<이름>`으로 불리는 실행 파일은 그룹을 `시험 도구`로 둠(함수와 커맨드는 남김)
  - 아래 단계 enum을 품는 variant(`daemon`, `sites`)는 묶음이라 커맨드가 아님. 그것만 고르는 분기(`Command::Daemon { action } => cmd_daemon(action)`)는 커맨드도 인라인도 아님. 시험 코드 안의 `match`(파싱 결과를 확인하는 것)도 보지 않음
  - 서로 다른 variant가 같은 이름이 되면 어느 것도 버리지 않음. 뒤의 것 id에 ` #2`, ` #3`을 붙이고 보고서 `adapters.commandCollisions`에 `이름 파일:줄 파일:줄`로 남김(없으면 이 항목은 보고서에 없음)
  - 다른 서브커맨드의 앞부분인 서브커맨드(`uv pip`)는 커맨드가 아님. 그것만 고르는 분기(`Commands::Pip(PipNamespace { cert, .. }) => …`)는 옵션을 읽는 코드로 봄. 분기 안에서 바깥 분기가 고른 variant를 다시 나누는 `match`도 새 서브커맨드가 아님
  - 같은 서브커맨드를 고르는 분기가 여러 `match`에 있으면(옵션을 미리 읽는 `match`와 실행하는 `match`) 서브커맨드를 가장 많이 고르는 `match`의 분기를 씀
  - clap 빌더(`crates/atlas-extract/src/clap_builder.rs`, 14단계 14-2)의 이름도 맨 위 커맨드부터 위 단계 이름을 모두 넣은 전체 경로. 커맨드 정의와 분기를 따로 읽고 이름으로 맞춤
    - 정의: `Command::new("x")`(`App::new`, `SubCommand::with_name`도. `std::process::Command`는 아님)에 `.subcommand(…)`, `.subcommands([…])`(`vec![…]`도)로 붙인 커맨드. 붙이는 것은 그 자리의 `Command::new` 사슬, 그것을 담은 변수(`let mut app = …; app = app.subcommand(…)`), 커맨드를 돌려주는 저장소 함수(`cmd::init::make_subcommand()`. 그 함수 안에서 다른 커맨드에 붙지 않은 `Command::new`). 이름은 `.name("…")`이 있으면 그것, 없으면 `Command::new`의 글자. 별칭(`alias`, `visible_alias`)은 커맨드를 더 만들지 않음. 맨 위 커맨드의 이름이 글자가 아니면(`Command::new(crate_name!())`) 그 파일의 실행 파일 이름
    - 분기: `m.subcommand()`, `m.subcommand_name()`, `m.subcommand().unwrap()`(`expect`)에 거는 `match`, 그 `match`의 `Some(s)` 분기가 묶은 이름에 다시 거는 `match s { ("show", c) => … }`, `if let Some(m) = x.subcommand_matches("a") { … } else if let …` 사슬. 패턴의 첫 문자열이 이름
    - 분기의 위 단계는 그 분기를 둘러싼 분기. 없으면 그 `match`가 있는 함수를 본문에서 부르는 분기(`Some(("db", m)) => db::run(m)`. 여럿이면 길마다 하나). 아래 분기를 품거나 넘겨 주는 분기는 묶음이라 커맨드가 아님
    - 정의에 맞추기: 맨 위 분기의 `match`가 고르는 이름을 서브커맨드로 가장 많이 가진 정의 커맨드에서 시작해 분기 이름을 따라 내려감. 같은 수가 여럿이면 그 `match`와 같은 파일의 정의. 그래서 표로 부르는 함수(`HANDLERS`의 `user::run`)의 `match`도 `tool user list`가 됨. 서브커맨드가 있는 정의 커맨드는 묶음이라 커맨드가 아님(`rustup show`처럼 서브커맨드 없이도 돌아가는 묶음도. derive와 같음). 정의를 못 찾으면 전처럼 분기가 있는 파일의 실행 파일 이름과 분기 이름들
    - 서로 다른 정의 커맨드가 같은 이름이 되면(argv[0]로 고르는 커맨드 줄 둘이 모두 `tool`) derive처럼 둘 다 남기고 뒤의 것에 ` #2`, 보고서 `commandCollisions`. 같은 정의 커맨드를 여러 `match`가 고르면 위의 가장 많이 고르는 `match`를 씀
    - 설명은 그 정의 커맨드의 `.about("…")`, 없으면 핸들러의 문서 주석
    - 고정 사례는 `fixtures/extract-builder`(시험 `crates/atlas-extract/tests/builder.rs`, 색인은 `cargo run -p atlas-extract --example builder-index`)
  - 핸들러는 분기가 일을 맡기는 함수. 본문이 식 하나이거나 문장 하나인 블록이면 본문에서 처음 나오는 저장소 함수
  - 문장 여러 개인 블록이면 문장마다 그 문장이 부르는 이름(부르는 함수, 메서드 사슬의 앞 호출, 인자 안의 호출. 클로저와 블록 안은 보지 않음) 중 처음 나오는 저장소 함수를 그 문장의 함수로 보고, 아래 차례로 처음 정해지는 것을 씀(13단계 13-2. 12단계까지는 호출인 문장 중 마지막 것이라 저장이나 캐시 갱신 같은 뒤처리가 핸들러가 됐음)
    1. 마지막 식이 저장소 함수를 부르면 그 함수(`Box::pin(g(y)).await`, `Ok(run(x)?)`). 마지막 식이 호출은 아니지만 안에서 공통 단계가 아닌 저장소 함수를 부르면(`if s { a(&x) } else { b(&x) }`) 인라인. 그 밖에는 값이 어느 호출의 결과에서 왔는지 `let` 이름을 거슬러 따라감(14단계 14-1). 마지막 식이 쓰는 이름을 묶은 `let`의 함수(`let page = c.move_page(&id).await?; refresh(&c, &id).await; (json!({"page": page}), …)`의 `move_page`). 그 `let`이 다른 이름을 보여 주기만 하면(`json!`, `format!` 같은 매크로, `moved.as_deref().unwrap_or(…)` 같은 이름의 메서드 사슬) 그 `let`이 쓰는 이름을 다시 따라감(`let moved = client.transition(&key, &to)?; refresh(client, &key); let id = moved.as_deref().unwrap_or(…); let line = format!("{key}: {id}"); Ok(Out::Text(line))`의 `transition`). `let made = match client.create(&key) { Ok(m) => m, Err(e) => return Err(…) };`처럼 `let`의 값이 `match`이면 `match`가 기대는 호출이 그 `let`의 함수
       - 후보가 다른 후보의 결과를 인자로 받으면 그 결과를 다듬는 것이라 뺌(`let file = client.download(&key)?; let path = config::normalize(&file);`의 `normalize`)
       - 따라간 `let`이 자기 호출 없이 안에서 공통 단계가 아닌 저장소 함수를 부르면(`let text = if offline { client.cached(&key) } else { client.fetch(&key)? };`) 인라인. 서로 다른 함수 후보가 여럿 남으면 아래 "한 단계에 후보가 여럿이면" 규칙으로 고르고, 못 고르면 인라인
       - 따라간 `let`이 모두 공통 단계이거나 함수를 부르지 않고 값을 만들면(`Ok(Self::Search(SearchRequest { query, filter, … }))`, `let cache = cfg.cache(); client.delete(&key)?; Ok(Out::Text(format!("{key} {cache}")))`) 2로 감. 2에서도 못 고르면 인라인이고 3은 보지 않음
    2. 값을 버리는 문장(`add_site(&mut cfg, args)?;`, `let _ = f(x);`, `if let Err(e) = client.assign(&key, &who) { … }`의 `assign`)
    3. `let` 문장(`let st = daemon::start(cfg).await?;` 뒤에 `st`를 찍기만 함). 분기 본문의 다른 곳(갈래, 반복, 클로저 안)에서 다른 저장소 함수를 부르지 않을 때만
  - 1에서 고르거나 1에서 2로 넘어와 고른 핸들러라도, 다른 문장이 `Err(…)`가 아닌 값을 돌려주며 함수를 끝내고(`if dry_run { let preview = client.preview(&key)?; return Ok(Out::Text(preview)); }`. 클로저와 `async` 블록 안의 `return`은 보지 않음) 그 문장이 공통 단계가 아닌 저장소 함수를 부르면 분기가 두 결과 중에서 고르는 것이라 인라인
  - 같은 `match`의 다른 분기도 부르는 함수(설정 저장, 캐시 갱신, 모든 질의가 읽는 필터)는 공통 단계라서 1의 마지막 식이 아니면 고르지 않음
  - 한 단계에 후보가 여럿이면 패턴이 묶은 이름(`args`, `id`, 그 이름으로 만든 `let` 이름)을 받는 것이 하나일 때 그것. 없거나 여럿이면 짐작하지 않고 인라인. 이름은 식의 낱말과 서식 문자열 안의 이름(`format!("{n}")`)으로 봄
  - 대문자로 시작하는 경로를 부르는 식(`Ok(…)`, `Self::Query(…)`처럼 튜플 구조체나 variant를 만드는 것)은 인자 안에 호출이 있을 때만 호출인 문장(`Ok(run(x)?)`). qdrant의 `Ok(Self::Query(QueryRequest { .., ..QueryRequest::new(n) }))`는 값을 만드는 문장이라 핸들러가 아님
  - 고정 사례는 `fixtures/extract-arms`(시험 `crates/atlas-extract/tests/arms.rs`, 색인은 `cargo run -p atlas-extract --example arms-index`)
  - tonic 서비스 trait의 impl이 여럿이면(실제 서비스와 그것을 감싸 텔레메트리를 더하는 래퍼) 생성된 서버를 만드는 `XServer::new(…)`나 `with_interceptor(…)`의 인자가 이름으로 적은 타입(`PointsServer::new(PointsTelemetryWrapper::new(s))`의 `PointsTelemetryWrapper`)의 impl을 핸들러로 씀. tonic이 처음 부르는 함수가 그것이고, 래퍼에서 안쪽 서비스로는 call이나 dyn 엣지로 이어짐. 인자가 변수뿐이라 타입을 모르면 전처럼 모든 impl이 후보이고 파일 순서로 처음 것. 클라이언트 호출의 net 엣지도 고른 impl로만 감
  - 생성된 클라이언트의 서비스 메서드는 그 타입의 고유 메서드만. `self.inner.clone().list_files(…)`의 `clone` 같은 trait 메서드는 서버 호출이 아님
  - 주기 작업에서 `sleep(d)`의 인자가 변수이고 그 루프 안에서 그 변수에 다시 값을 넣으면(`d = (d * 2).min(max)`) 기다리는 시간을 늘리며 조건이나 다시 시작을 기다리는 루프라 `TIMER`로 보지 않음
  - 시험 코드(`#[test]`, `#[cfg(test)]` 모듈, `tests/`)가 만든 라우터와 앱은 진입점으로 세지 않음. 거기서 부르는 핸들러는 그 시험의 진입 함수가 됨
  - 미들웨어는 `layer`, `wrap` 인자 안에 값으로 넘긴 함수(`from_fn(require_key)`, `with_extractor(extract_tokens)`)만. 인자 안에서 부르는 함수(`Extension(config.github_token())`, `Limiter::new(n)`)는 라우터를 만들 때 한 번 부르는 것이라 그 함수의 call 엣지로 둠
- 분기 본문이 함수 하나를 부르지 않고 코드를 직접 쓴 경우(위 규칙으로 고를 함수가 없는 블록. `if`의 갈래 안에서만 부르는 블록도 여기에 듦. 그 자리에서 부르는 클로저)는 핸들러 함수가 없으므로 커맨드를 만들지 않고 보고서의 `inlineHandlers`에 `동사 경로 파일:줄`이나 `커맨드 파일:줄`로 남김. 함수로 빼면 잡힘
- 저장소 함수 없이 등록한 axum `fallback`, `fallback_service`, `nest_service`, `route_service`(tower-http `ServeDir` 같은 서비스)도 핸들러 함수가 없는 진입점이라 `inlineHandlers`에 `FALLBACK 파일:줄`, `SERVICE 경로 파일:줄`로 남김. `fallback(handler)`처럼 저장소 함수를 넘기면 아직 커맨드로 만들지 않고 call 엣지로 둠
- MCP 도구(`crates/atlas-extract/src/mcp.rs`): 도구마다 커맨드 하나. 그룹과 동사는 `MCP`, 라벨은 도구 이름, id는 `MCP 도구이름`
  - 직접 만든 서버: 패턴이 메서드 문자열 `"tools/call"`인 분기(시험 코드 밖)에서 시작. 요청을 `#[serde(tag = "method")]` enum으로 받는 서버는 `#[serde(rename = "tools/call")]`인 variant를 패턴에 쓴 분기(`McpRequest::CallTool { params } =>`)를 같은 분기로 봄(`"tools/list"`도 같음). variant는 패턴 경로의 마지막 이름 자리 SCIP 심볼로 찾고, 색인에 심볼이 없으면 enum과 variant 이름으로 맞춤. `tag = "method"`가 없는 enum의 같은 rename은 MCP 메서드로 보지 않음. 분기 본문과, 거기서 부르는 저장소 함수의 본문을 3단계까지 코드가 도는 차례(본문 먼저, 부르는 함수는 소스 순서로 깊이 우선)로 따라가며 문자열 패턴이 있는 `match`를 모음. 그중 도구 목록에 있는 이름을 가장 많이 고르는 `match`(목록을 못 찾으면 이름이 가장 많은 것)가 도구를 나누는 곳. 같으면 나중에 도는 것(인자 검사가 먼저 돌고 실행이 뒤). `"tools/call"` 분기에서 닿지 않는 문자열 `match`는 도구 이름과 같은 문자열이 있어도 보지 않음
  - 그 `match`의 분기마다 패턴의 문자열이 도구 이름(`"a" | "b" =>`는 둘). 등록 위치는 그 분기, 핸들러는 clap 분기와 같은 규칙(`adapters.rs`의 `arm_handler_shared`). 다만 공통 단계는 그 `match` 하나가 아니라 `"tools/call"`에서 닿는 도구 이름 `match` 모두(인자 검사, 캐시 판단, 실행)의 분기에서 셈. 인자를 읽는 함수(`args.optional_i64("sprint_id")`)는 검사 `match`와 실행 `match`가 함께 부르므로 핸들러가 되지 않음. 핸들러가 없으면 커맨드를 만들지 않고 `inlineHandlers`에 `MCP 도구이름 파일:줄`
  - 설명은 `"tools/list"` 분기에서 같은 방법으로 닿는 코드의 글자 그대로인 문자열에서 읽고 첫 문장만 씀. `"name": "x"`(또는 `name: "x"`) 뒤에서 같은 객체의 같은 깊이에 처음 오는 `"description": "…"`, 또는 첫 두 인자가 문자열인 호출 `f("x", "…", …)`(`vec![…]` 같은 매크로 안도 봄). `format!(…)`처럼 글자 그대로가 아니면 핸들러의 문서 주석 첫 문장
  - rmcp: `#[tool_router]`가 붙은 impl 안의 `#[tool]`이나 `#[tool(…)]` 메서드(속성 경로의 마지막 이름으로 봄). 이름은 `name = "…"`, 없으면 메서드 이름. 설명은 `description = "…"`, 없으면 문서 주석(rmcp 3.9.0이 하는 대로). 핸들러는 그 메서드, 등록 위치는 `#[tool]` 줄
  - rmcp 라우트를 손으로 만든 경우(시험 코드 밖): `ToolRoute::new(도구, 함수)`와 `ToolRoute::new_dyn(도구, 클로저)`는 그 호출 자리, `with_route((도구, 함수))`와 `with_route(함수.name("x").description("…"))`는 `with_route` 자리가 등록 위치. 라우터에 넣는 곳(`with_route`, `add_route`, rmcp `Router::with_tool`)이 다른 함수여도 됨
    - 도구 이름과 설명은 `Tool::new("x", "…", schema)`처럼 첫 두 인자가 글자 그대로인 호출(`make_tool::<P>("x", "…")` 같은 저장소 함수도), `Tool { name: …, description: … }`, 같은 함수에서 앞서 그런 값을 담은 `let` 이름, 그 값에 메서드를 더 부른 것(`Tool::new(…).with_annotations(…)`)에서 읽음. `"x".into()`, `Cow::Borrowed("x")`, `Some("x".to_string())`도 글자 그대로로 봄. 이름이 글자 그대로가 아니면(`Tool::new(spec.name.clone(), …)`, 목록을 도는 `for`) 커맨드를 만들지 않음
    - 핸들러는 넘긴 함수(`Self::echo`, `run_x`). 클로저면 그 안에서 부르는 저장소 함수가 하나일 때 그 함수(`|c| Box::pin(check_tool(c))`), 둘 이상이면 그 자리에서 일을 한다고 보아 `inlineHandlers`에 `MCP 도구이름 파일:줄`
    - `with_async_tool::<T>()`, `with_sync_tool::<T>()`: 이름은 `impl ToolBase for T`의 `fn name()`, 설명은 `fn description()`이 돌려주는 글자 그대로인 문자열. 핸들러는 `impl AsyncTool<S> for T`(또는 `SyncTool`)의 `invoke`, 등록 위치는 `with_async_tool` 줄. `T`와 impl의 타입은 SCIP 심볼로 맞추고, 어느 쪽에 심볼이 없으면 이름으로 맞춤
    - 이 어댑터가 찾은 도구는 소스 차례(문서, 위치)로 씀
  - 같은 도구 이름이 둘 나오면 먼저 찾은 것만 씀. 보고서 `adapters.mcpTools`는 만든 커맨드 수(0이면 쓰지 않음)
  - 도구 이름을 `HashMap`에 넣어 찾는 서버(`match` 없이 `tools.get(name)`), 도구 목록을 생성자에서 필드에 넣고 `"tools/list"` 분기가 그 필드만 읽는 서버의 설명은 아직 못 찾음
- 실제 저장소 넷의 진입점 정답 목록을 `watch/expected/`에 손으로 써 두고 감시에서 맞춤(7.5)

### 2.3 경계 연결

- 채널: `Sender<T>::send`를 부르는 함수와 같은 T의 `Receiver<T>::recv` 루프를 가진 함수를 chan 엣지로 연결
- spawn: `tokio::spawn(f(...))`의 대상 async fn으로 spawn 엣지
- 네트워크: 같은 저장소 안의 클라이언트 코드(reqwest URL 패턴, tonic 생성 클라이언트 메서드)를 서버 라우트나 서비스 메서드와 맞춰 net 엣지
- `repo-atlas build`에서는 어떤 호출인지를 호출 이름 위치의 SCIP 심볼로 판단함(`tokio … task/spawn/spawn().`, `tokio … sync/mpsc/…[Sender<T>]send().`, `tokio … sync/watch/…[Receiver<T>]changed().`/`wait_for`/`borrow`/`borrow_and_update`, `reqwest … blocking/get().`). `tokio::select!`, `futures::select!`의 분기(`biased;`, `else =>` 포함)는 `future`, 가드, 본문을 `syn::Expr`로 파싱해 호출과 조건 라벨(`[select: events_rx.recv()]`, `[select: tick.tick() if animating]`)을 추출함. 채널의 메시지 타입 T는 SCIP 시그니처(보내는 쪽 인자의 지역·필드·심볼 시그니처와 송신자 제네릭 인자, 받는 쪽 receiver 식의 지역·필드 시그니처 제네릭 인자)에서 먼저 읽고, 같은 짧은 이름의 서로 다른 비공개 타입이 섞이지 않도록 SCIP 타입 심볼로 맞춤. 시그니처를 얻지 못할 때만 본문 글자 정규식(`Receiver<T>`, `Sender<T>`, `channel::<T>`)과 인자 구문을 씀. `()`를 보내는 채널은 엣지를 잇지 않고 보고서 `adapters.signalChannels`로 따로 셈. URL은 요청하는 함수 안의 문자열에서 경로 부분(`{server}/v1/items` → `/v1/items`)을 라우트와 맞춤. chan과 net은 `conf: "inferred"`
- 공통 유틸(hub): 호출자 수 상위 함수를 hub로 표시. 기준값은 보고서에 남김

### 2.4 의미 보강 (LLM)

- 함수마다 한국어 요약 한두 문장, 예상 질문 2~3개(한/영). 입력은 함수 본문과 직접 호출 관계
- 커맨드 설명 한 줄
- 조건식 원문을 사람 말로 바꾼 라벨
- statechart 매핑: 4장 참고
- 비용을 줄이려면 진입점에서 도달하는 함수부터 처리하고, 도달하지 않는 함수는 모듈 단위 요약만 생성

### 2.5 검색

- 기본: 식별자, 요약, 문서 주석, 키워드를 묶은 BM25F 인덱스(`crates/atlas-engine/src/search.rs`). 모델 없이도 한국어 질문이 한국어 요약과 맞물림. 예상 질문(2.4)이 생기면 같은 인덱스에 필드로 더함
  - 필드와 가중치: 이름 3, 키워드 2, 요약 1, 문서 주석(`doc`, DATA-SCHEMA 3장) 0.7, 경로(함수 id와 파일 경로) 0.5. k1은 1.2, b는 요약과 문서 주석 0.75, 나머지 0.5. idf는 ln(1 + (N − n + 0.5) / (n + 0.5))
  - 영어와 식별자: `_`와 CamelCase 경계로 나누고(`BlockCache` → `block`, `cache`, `SSTable` → `ss`, `table`), 나뉜 단어는 통째(`blockcache`, `wal_append`)도 넣음. 두 글자 미만과 영어 불용어 44개는 뺌. 복수형 `s`만 떼고 다른 어미는 두는 대신, 질문 단어는 그 단어로 시작하는 더 긴 색인어(세 글자부터, 64개까지)와 그 단어의 앞부분인 네 글자 이상 색인어를 절반 가중치로 함께 찾음(`replay` → `replayed`, `compaction` → `compact`). `ed`, `ing`로 끝나면 뗀 어근으로도 찾음. 한 질문 단어가 여러 색인어에 맞으면 가장 높은 것 하나만 셈
  - 한국어: 조사나 어미를 하나 떼고(`삭제하면` → `삭제`) 두 글자씩 끊음(`디스크` → `디스`, `스크`). 한 글자가 남으면 그대로 두되 조사 한 글자(`WAL은`의 `은`)는 버림. 형태소 사전 없이 띄어쓰기와 조사가 달라도 맞물리게 하려는 것. 질문의 한 단어가 k개 쌍으로 끊기면 그중 절반 이상이 맞는 함수에만 그 단어 점수를 줌. 그래서 `레이트리밋`이 `마이그레이션`의 `레이` 하나로 맞지 않음
- 순위 보정: 어느 커맨드에서도 닿지 않는 함수는 점수 × 0.75(커맨드가 없는 데이터는 보정 없음). 점수 상위 12개 안에서, 호출 한 단계(방향 무관)로 이어진 다른 후보가 있으면 그 후보 점수의 0.2를, 공통 유틸(hub)이 아닌 함수를 거쳐 두 단계면 0.1을 더함(둘 중 큰 것 하나). 보정한 점수 × 100을 반올림해 순위를 매기고 상위 6개를 보임
  - 점수 계산은 덧셈, 곱셈, 나눗셈만 쓰고 로그도 직접 계산하므로 네이티브 엔진과 WebAssembly 엔진의 점수가 비트 단위로 같음
- 색인: 뷰마다 처음 검색할 때 만들거나, 뷰어가 첫 화면을 그린 뒤 쉬는 시간에 함수 1000개씩 미리 만듦(`View::prepare_search`, wasm `prepareSearch`). 나눠 만들어도 결과는 같음(`crates/atlas-engine/tests/golden.rs`)
- 품질 확인: 질문 세트 `watch/questions/`와 `node watch/questions/eval.mjs`. 지금 세트는 에이전트가 코드를 읽고 쓴 임시 세트이고, 사람이 쓴 세트(5장의 검증 질문 세트)가 오면 바꿈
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
- 히스토리 worktree를 만들고 지우는 git 명령은 대상 저장소의 git hook을 돌리지 않음(`core.hooksPath=/dev/null`). 대상의 빌드 스크립트가 hook을 깔 수 있음(qdrant의 dev-dependency rusty-hook은 `cargo check` 때 `post-checkout` hook을 깔고, 그 hook은 `cargo install rusty-hook`을 돌린 뒤 `PATH`에서 그 도구를 찾지 못하면 실패함. `git worktree add`는 post-checkout hook의 종료 코드를 돌려줌)
- workspace가 저장소의 하위 폴더에 있으면(monorepo) 임시 worktree에도 저장소 전체를 꺼내고 같은 하위 폴더를 색인함. 바뀐 파일은 `git diff --numstat --relative`로 그 폴더 안의 것만 그 폴더에서 본 경로로 씀. 결과는 같은 커밋을 workspace가 저장소 루트에 있게 만든 것과 sha 말고는 같음(`crates/atlas-cli/tests/cli.rs`의 `history_of_a_workspace_in_a_subfolder`)
- `repo-atlas build <폴더> --append atlas-data.json [--to <커밋>] [--out <파일>]`: 데이터의 마지막 커밋 뒤부터 `--to`(기본 HEAD)까지 first-parent 커밋만 색인해 커밋으로 더함. 앞 스냅샷은 데이터의 변경분을 다시 적용해 얻으므로 마지막 커밋을 다시 색인하지 않음. `--out`이 없으면 그 파일을 고쳐 씀(다 만든 뒤 한 번에 씀)
  - 결과는 같은 범위를 `--commits`로 한 번에 만든 것과 바이트 단위로 같음(`crates/atlas-cli/tests/cli.rs`의 `append_gives_the_same_bytes_as_one_full_build`)
  - 거부(종료 코드 2, 파일은 그대로): 데이터의 feature 설정(`index`)과 이번 설정이 다름(아래), 데이터에 커밋 히스토리가 없음, 데이터 검사 오류, 마지막 커밋을 저장소에서 못 찾음, 마지막 커밋이 끝 커밋의 조상이 아님(rebase, force push, 다른 브랜치), 조상이지만 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). 검사 오류가 아니면 처음부터 `--commits`로 다시 만들면 됨
  - 새 커밋이 없으면(마지막 커밋이 끝 커밋과 같음) 오류가 아님. "새 커밋 없음"을 보이고 종료 코드 0. 데이터는 그대로 두고, `--out`이 다른 파일이면 그대로 복사함
  - `--commits`, `--last`, `--scip`과 함께 쓸 수 없음. 저장소 이름, `policy`, `couplings`, `ui`, 기준 스냅샷은 기존 데이터의 것을 그대로 둠. `atlas.toml`을 바꿨으면 `--commits`로 다시 만듦
  - 새 커밋에는 전체 Git SHA를 저장한다. `diff`는 전체 SHA와 유일한 접두사를 받는다. 이전 자료에 축약 SHA만 남은 커밋은 저장된 SHA로 조회하거나 원본 저장소에서 다시 색인한다.
- `repo-atlas build <폴더> --features a,b`(그리고 `--all-features`, `--no-default-features`): 이 cargo feature로 색인함
  - 이름은 쉼표나 빈칸으로 나누고 옵션을 여러 번 줘도 됨. cargo가 workspace 루트에서 받는 것과 같음: 그냥 이름은 그 feature가 있는 workspace 패키지마다 켬(uv의 `self-update`는 `uv`와 `uv-cli`), `패키지/feature`는 그 패키지에서만, 패키지 자리가 의존성 이름이면 그 의존성의 feature. `--all-features`는 다른 둘과 함께 쓸 수 없음
  - rust-analyzer에는 `scip --config-path`로 설정 `cargo.features`(이름 목록, `--all-features`면 `"all"`)와 `cargo.noDefaultFeatures`를 줌. rust-analyzer는 이 설정을 자기 `cargo metadata`와 빌드 스크립트, proc-macro를 빌드하는 `cargo check`에 넘기므로 OUT_DIR도 같은 feature로 채워짐(작은 workspace의 build.rs가 `CARGO_FEATURE_*`를 보고 만든 파일로 확인함)
  - 색인 전에 이름을 검사함(`cargo metadata --no-deps`의 패키지와 feature). rust-analyzer 1.99.1은 cargo가 받지 않는 이름이면 `cargo metadata`가 실패한 뒤 `--no-deps`로 다시 읽어 의존성 없이 색인하고 종료 코드 0을 돌려주기 때문. 의존성의 feature는 이 출력에 없어 검사하지 못하므로, feature 옵션이 있을 때 rust-analyzer 로그에 그 경고(`returning succeeded result with --no-deps`)가 있으면 build를 멈춤
  - 쓴 설정은 데이터의 `index`(DATA-SCHEMA 2장), `--report`의 `index`, 요약의 "색인한 cargo feature" 줄에 남음. 옵션이 없으면 셋 다 없고 데이터와 보고서는 전과 바이트 단위로 같음
  - `atlas.toml`의 `[index]`(`features`, `all_features`, `no_default_features`)로도 줌. 명령줄에 셋 중 하나라도 있으면 `[index]`는 통째로 보지 않음
  - `--scip`과 함께 주면 색인하지 않으므로, 그 SCIP을 같은 설정으로 만들었다고 보고 이름을 검사한 뒤 적기만 함
  - 히스토리(`--commits`, `--last`)는 모든 커밋을 같은 설정으로 색인하고 커밋마다 이름을 검사함(그 커밋에 없는 feature면 멈춤). `--append`는 데이터의 `index`와 이번 설정(명령줄이나 `atlas.toml`)이 다르면 거부함. 한 데이터 안에서 커밋마다 feature가 다르면 feature 때문에 생긴 함수가 그 커밋의 변경처럼 보이기 때문. 설정을 바꾸려면 `--commits`로 다시 만듦
- `atlas.toml`(선택): 추출이 스스로 알 수 없는 것을 적음. `[repo]` 이름과 배지, `exclude` 경로 접두어, `[policy]` 전체 실행 규칙, `[[couplings]]` 호출 그래프에 안 보이는 데이터 결합, `[[commands]]` 어댑터가 못 찾는 진입점(주기 작업 등), `[ui]` 시작 커맨드와 예시 질문, `[index]` 색인할 cargo feature. 모르는 키는 오류. 형식은 `crates/atlas-common/src/config.rs` 맨 위 주석
- 히스토리를 만들 때 `atlas.toml`은 커밋마다 읽지 않고 지금 폴더의 것 하나를 모든 스냅샷에 씀

### 2.8 C/C++ 저장소

`docs/archive/PLAN-cpp.md`의 C1-1. 추출기는 `crates/atlas-cpp`이고 데이터 형식(`repo-atlas/1`), 검사, 패킹, 화면은 Rust와 같음.

- `repo-atlas build <폴더>`: 폴더에 `Cargo.toml`이 없고 `compile_commands.json`(폴더나 `build/`)이나 `CMakeLists.txt`가 있으면 C/C++로 만듦. `--lang rust|cpp`로 고르고, `--compile-commands`를 주면 C/C++
- 준비: libclang(배포판 clang 18의 `libclang-18.so.1`, Windows는 LLVM의 `libclang.dll`, macOS는 `libclang.dylib`). 실행할 때 불러오므로 없으면 C/C++ build만 안내와 함께 멈추고 Rust build는 영향이 없음. 찾지 못하는 곳에 있으면 `LIBCLANG_PATH=<폴더>`
- 컴파일 명령을 찾는 차례: `--compile-commands <파일>`, `atlas.toml`의 `[cpp] compile_commands`, 폴더의 `compile_commands.json`, `build/compile_commands.json`, Visual Studio "폴더 열기"의 `out/build/<프리셋>/compile_commands.json`(둘 이상이면 고르라는 오류). 모두 없고 `CMakeLists.txt`가 있으면 `cmake -S <폴더> -B <빌드 폴더> -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON`으로 configure만 하고 빌드는 하지 않음
  - 빌드 폴더는 `$TMPDIR/repo-atlas-cmake-<저장소 경로의 해시>`. 다음 실행이 같은 폴더를 다시 쓰고, 대상 저장소 안에는 아무것도 쓰지 않음. `[cpp] build_dir`로 바꾸고 `[cpp] cmake_args`로 CMake 인자(`-DBUILD_TESTING=OFF` 등)를 줌. ninja가 없으면 CMake의 기본 생성기
  - Makefile 저장소는 `bear -- make`나 `repo-atlas cdb generate <루트> --log make.log --out compile_commands.json`으로 `compile_commands.json`을 만들어 `--compile-commands`로 줌. meson은 빌드 폴더에 이 파일을 씀
  - 사내 make 래퍼 로그가 GNU make의 `Entering directory` 대신 별도 마커 줄(예: `echo "Making proj/lib/a"`)로 서브디렉터리를 알리면 `--dir-marker 'Making proj/(\S+)'`(또는 `--cwd <상위> --dir-marker 'Making (\S+)'`)를 줌. 캡처 그룹 1에서 따옴표를 떼고 `--cwd`(기본 `<루트>`) 기준 상대 경로로 해석함. 디렉터리 이동 표시가 0건이고 상대 경로 파일이 있으면 `cdb generate`가 경고를 냄
  - 커맨드 단위로 자르기(v0.5.7): `repo-atlas cdb slice <atlas> --command <id|라벨|함수 id>… --cdb <전체 CDB> --out <부분 CDB>`는 커맨드에서 닿는 함수의 번역 단위 항목만 원문(`command`/`arguments`, 같은 파일의 여러 구성) 그대로 씀
    - `--depth <N>`: 핸들러에서 N홉까지. 없으면 닿는 함수 전체. `--report <빌드 보고서>`: `unitCoverage`로 닿은 헤더를 포함하는 번역 단위를 더함. 없으면 경고하고 못 맞춘 헤더를 `unmatchedHeaders`로 알림. `--include-files <목록 파일>`: 한 줄에 하나씩 적은 파일을 더함
    - 경로는 `build`와 같은 `--path-map`, `--include-root`, `--symlinks`로 맞춤. 저장소 루트를 하나로 추론할 수 없으면 `--root <저장소>`가 필요함. 이미 있는 `--out`은 `--overwrite`가 있어야 바꾸고, 입력 파일은 덮어쓰지 않음. 커맨드를 못 찾거나 여럿이면 종료 코드 2
  - `repo-atlas cdb units <폴더> --compile-commands <CDB> [--symlinks keep|resolve] [--include-root …] [--path-map …]`(v0.5.7): `atlas.toml`과 제외 규칙까지 적용해 `build`가 고를 번역 단위를 정렬한 JSON 문자열 배열로 출력함
  - `repo-atlas cdb audit <CDB> --semantic [--sample-by-config <N>] [--max-samples <N>]`(v0.9.0): 명령줄에서 함정을 찾고, 같은 컴파일 설정마다 번역 단위 `N`개(기본 1, 0은 거부)를 파싱해 확인함. `--max-samples`는 파싱할 전체 수의 상한이고 번역 단위가 많은 설정부터 고름(기본 제한 없음). `--semantic`이 없으면 파싱하지 않고 보고서도 전과 같음. 문제를 찾아도 종료 코드는 0
    - `issues[].class`: `whitespace_macro`(공백에서 나뉜 `-D`), `shell_quote`(남은 따옴표), `non_source_input`(`missing.o`처럼 소스가 아닌 입력), `lang_std_mismatch`(C에 C++ 표준, 또는 그 반대), `resource_header_collision`(다른 컴파일러의 내장 헤더), `openmp_issue`(`omp.h` 없음, `#pragma omp` 줄의 오류 등). 행마다 `count`(찾은 수), `confirmedBySemantic`(파싱으로 확인했는지를 말하는 `true`/`false`. 수가 아님), `sample`
    - `semantic`: `units`, `configGroups`, `sampledUnits`, `cleanUnits`, `errorUnits`, `failedUnits`. 옳은 `-DMSG="a b"`, `-x c++ a.c -std=gnu++17`, 오류 없는 `-fopenmp`는 문제로 치지 않음
  - 빌드가 만드는 헤더(`config.h`, protobuf 생성 코드 등)를 읽는 저장소는 먼저 빌드해 두어야 오류 없이 읽힘. 오류가 난 번역 단위도 읽힌 함수는 넣고, 보고서에 그런 번역 단위 수와 처음 메시지를 남김. libclang이 번역 단위를 아예 못 만든 경우(`failedUnits`)에는 유효 언어(`lang`), DB의 드라이버(`driver`), 그리고 `clang -fsyntax-only`가 낸 첫 `error:`/`fatal error:` 줄을 함께 적음. CI에서는 `repo-atlas gate atlas-data.json --report report.json --max-unit-errors 0`(`unitsWithErrors + failedUnits` 합계 검사)로 실패 번역 단위를 차단할 수 있음
  - 이미 오류가 있는 저장소의 CI(v0.6.0): `repo-atlas gate atlas-data.json --report report.json --prev-report prev-report.json --max-new-unit-errors 0 --max-new-failed-units 0`. 같은 파일의 여러 컴파일 구성까지 번역 단위 경로별로 세어 이전 보고서보다 늘어난 것만 보고 그 경로를 모두 적음. `--prev-report`는 `--prev`(이전 atlas)와 따로 줄 수 있음. `--max-new-unit-errors`에는 두 보고서의 `unitCoverage`가 필요하고, 없으면 종료 코드 2
  - 모든 오류 보기(v0.6.0): `build`와 `update`의 `--diagnostics-out diag.jsonl`. 번역 단위 차례로, 캐시에서 읽은 단위와 `--shard` 빌드의 것까지 씀. 히스토리 옵션, `--pch-warm`과는 함께 쓸 수 없음. 형식은 DATA-SCHEMA 19장
  - 진행 기록(v0.9.0): `build --progress-jsonl <파일>`은 단계, 파싱 수, 끝이나 오류를 일어나는 대로 한 줄에 하나씩 씀. 모든 언어와 `--shard`, `--estimate`에서 쓰고 `--data`와는 함께 쓸 수 없음. stderr 출력은 그대로임. 컴파일 명령을 찾거나 CMake가 쓰는 자리(`[cpp] build_dir`의 `compile_commands.json` 등)와 `--merge-shards` 폴더 안의 `.sg01`은 거부함. 형식은 DATA-SCHEMA 19장
    - `--shard-queue`의 `parse_progress`는 워커가 한 번에 선점한 묶음의 것임: `done`, `total`, `hits`, `parsed`, `etaMs`가 묶음마다 0부터 다시 시작하고, 큐 전체의 진행률이 아님
    - 옵션과 설정(`atlas.toml`)의 오류는 파일을 열기 전에 알리므로 파일을 만들거나 바꾸지 않음. 진행 기록을 끝까지 쓰지 못하면(디스크 부족 등) 빌드가 되었어도 종료 코드 2
    - 컴파일 명령을 스스로 찾는 빌드에서는 그 찾는 자리(`compile_commands.json`, `build/compile_commands.json` 등)에 쓰지 않음
    - 이미 있는 파일은 거부함(종료 코드 2). `--overwrite`를 주어도 첫 줄이 최상위 `"schema":"repo-atlas-progress/1"`인 JSON일 때만 덮어씀. 소스, 빈 파일(`__init__.py` 등), 저장소 밖의 헤더는 한 바이트도 바꾸지 않고 종료 코드 2
  - 옛 데이터 옮기기(v0.6.0): `repo-atlas migrate --atlas old.json --report old-report.json --out new.json`은 `compileConfig.units`를 그 빌드의 전체 보고서에서 복원함. 보고서가 없으면 `--compile-commands <CDB> --repo <폴더>`와 `build`에 준 `--include-root`, `--path-map`, `--symlinks`를 줌. `--repo`를 주면 `fileHashes`와 비교해 바뀐 파일과 다시 파싱할 번역 단위를 알리고, `--snapshot-id <ID>`는 바뀌거나 없어진 파일이 없을 때만 적음. `--dry-run`은 결과만 보임
  - 전부터 실패하던 번역 단위가 있는 저장소의 `update`: `--base-report <기준 빌드의 보고서>`를 주면 새로 실패한 것이 있을 때만 멈춤(v0.6.0). 주지 않으면 실패한 번역 단위가 하나라도 있을 때 멈춤
- 타깃(데이터의 `crates`): CMake File API(codemodel v2)의 실행 파일과 라이브러리, CMake가 정한 차례(이름 순). configure할 때 쿼리를 넣고, 주어진 컴파일 명령 파일 옆에 응답(`.cmake/api/v1/reply`)이 있으면 그것도 읽음. 응답이 없고 저장소에 `CMakeLists.txt`가 있으면 새 임시 폴더(`$TMPDIR/repo-atlas-cmake-targets-…`)에 쿼리를 넣고 configure만 해서 타깃을 읽은 뒤 그 폴더를 지움(C3-2). 이때 컴파일 명령 파일 옆 `CMakeCache.txt`의 `BOOL`, `STRING` 항목(`CMAKE_`로 시작하는 것은 `CMAKE_BUILD_TYPE`만)과 `[cpp] cmake_args`를 넘김. 사용자의 빌드 폴더에는 쓰지 않음. configure가 실패하거나 어느 타깃의 소스에도 없는 번역 단위가 있으면 맨 위 폴더마다 하나(맨 위에 있는 파일은 저장소 이름)이고, 까닭은 보고서 `targetsNote`
  - 함수의 타깃: 그 파일을 소스로 가진 타깃. 헤더는 그 헤더의 함수를 읽은 번역 단위들의 타깃 가운데 소스 폴더가 헤더와 가장 많이 겹치는 것
- 파싱: 컴파일 명령마다(같은 파일이 여럿이면 처음 것) libclang으로 읽음. clang crate는 한 프로세스에 libclang 하나만 허용하므로 번역 단위를 `--jobs N`개 프로세스(`repo-atlas cpp-worker`)에 나눔. 기본은 코어 수(8까지). 결과는 번역 단위 경로 차례로 합치므로 N과 상관없이 같은 데이터
  - 나누는 법(C3-3): 프로세스들이 큐 하나에서 번역 단위를 하나씩 가져감(소스 파일이 큰 것부터). 프로세스는 첫 줄로 범위(`Scope`)를, 다음 줄마다 번역 단위 하나를 받고, 읽는 대로 그 결과를 한 줄로 돌려줌. 결과는 번역 단위 차례의 자리에 넣으므로 어느 프로세스가 읽었는지와 상관없음
  - `ATLAS_CPP_PROFILE=1`: 번역 단위마다 libclang, 진단, 함수 걷기, HTTP, 간접 엣지, 시험과 API, 해제에 걸린 초와 정의, 호출 수를 한 줄씩(`profile <파일> libclang=… walk=…`), 합치기의 구간마다 걸린 초를(`profile assemble <구간>=…`) 표준 오류에 씀. 데이터는 바뀌지 않음
  - 컴파일 명령에서 앞단 래퍼(`env`, `FOO=bar`, `ccache`, `sccache`, `distcc`, `libtool --mode=…`), 컴파일러, 소스 파일, `-c`, `-o`, 의존 파일 옵션(`-MD`, `-MF` 등)을 빼고 `-w`(경고 끔)와 `-fparse-all-comments`(`//` 주석도 함수에 붙임)를 더함
  - 번역 단위의 언어는 libclang이 읽는 언어: 마지막 `-x`(`c`, `c-header`면 C), 없으면 파일 끝말(`.c`, `.h`, `.i`면 C, 나머지는 C++). 단, 명령에 명시적 `-x`가 없고 소스 파일이 `.c`일 때 컴파일러 드라이버가 `g++`·`c++`·`clang++`(접두사·버전 접미사 포함, 또는 `--driver-mode=g++`)이거나 `atlas.toml`의 `[cpp] force_cpp = true`이면 `-x c++`를 자동 주입함(`clang++ --driver-mode=cl`의 기본 C 입력은 `-x c`로 보존). 선언의 언어(libclang은 C++ 번역 단위의 `int main()`도 C로 알림)로 정하지 않음. C 번역 단위의 함수는 모두 C 연결이고(공개 API 규칙 1), 보고서의 `lang`도 이것으로 정함
- 다른 OS(C3-4, 쓰는 순서와 시험한 범위는 `docs/OS-SUPPORT.md`)
  - libclang: clang-sys가 보는 곳(`LIBCLANG_PATH`가 있으면 그곳만, 없으면 `llvm-config`, `C:\Program Files*\LLVM`, Command Line Tools 등)에 없으면 `crates/atlas-cpp/src/libclang.rs`가 더 봄. Windows는 `PATH`의 폴더, `%ProgramFiles%\LLVM\bin`, `%LOCALAPPDATA%\Programs\LLVM\bin`, Scoop, `%VCINSTALLDIR%Tools\Llvm`. macOS는 `$HOMEBREW_PREFIX/opt/llvm/lib`, `/opt/homebrew/opt/llvm/lib`, `llvm@N`, MacPorts. 찾으면 `build`가 `LIBCLANG_PATH`를 정해 같은 명령을 한 번 더 실행함(프로세스가 자기 환경을 바꾸려면 unsafe 코드가 들기 때문). 없으면 OS마다 설치할 것을 적은 안내로 멈춤
  - `command` 문자열: Windows에서, 또는 컴파일러가 Windows식(`C:\…`, `….exe`, `cl`, `clang-cl`)이면 Windows 프로그램의 규칙(`\`는 `"` 앞에서만 특별함)으로, 그 밖에는 POSIX 셸처럼 나눔. 응답 파일 `@파일`은 명령의 폴더에서 읽어 펼침(UTF-8, BOM이 있는 UTF-16). 없는 응답 파일은 뺌
  - MSVC 명령(컴파일러가 `cl`이나 `clang-cl`, 또는 `--driver-mode=cl`): `/I`, `/D`, `/U`, `/FI`, `/external:I`, `/TC`, `/TP`, `/std:`, `/EHsc`, `/MD` 등을 clang 옵션으로 바꾸고 출력, 최적화, 경고, `/Zc:` 같은 나머지는 뺌(`compdb::msvc_to_clang`, 표는 `docs/OS-SUPPORT.md` 2.3). `--driver-mode=cl`을 libclang에 넘기지 않고 바꾸는 까닭: 뒤의 처리(`-I`의 상대 경로, `-x`로 정하는 언어)가 clang 옵션을 읽고, Linux에서도 같은 코드로 시험할 수 있음. LLVM의 Windows clang은 기본 타깃이 MSVC라 MSVC 헤더와 `-fms-compatibility`는 그대로 따라옴
  - macOS: 명령에 `-isysroot`, `--sysroot`가 없으면 `SDKROOT`나 `xcrun --show-sdk-path`의 SDK를 `-isysroot`로 더함
  - 경로: 저장소 폴더와 컴파일 명령의 파일은 `\\?\` 없는 꼴로 정리함(`paths::canonical`). 저장소 안인지는 `Path::strip_prefix`로 보고, 안 되면 Windows 경로에 한해 `\`와 `/`, 대소문자, `.`, `..`, `\\?\`, UNC를 가리지 않고 견줌(`paths::relative`). 그래서 데이터의 `file`과 id의 `@파일`은 어느 OS에서나 `/`로 나눈 같은 상대 경로. Linux와 macOS의 경로는 이 규칙에 들지 않아 결과가 그대로
  - 파싱 프로세스는 `std::process::Command`로 같은 실행 파일(`current_exe`)의 `cpp-worker`를 띄우고 stdin과 stdout으로 JSON을 주고받음. fork나 신호를 쓰지 않으므로 Windows도 같은 코드
- 함수: 저장소 안(시스템 헤더, 저장소 밖 파일, `exclude`와 `[cpp] exclude`의 경로가 아닌 곳)에 본문과 함께 정의된 함수, 메서드, 생성자, 소멸자, 변환 함수, 함수 템플릿. `= default`와 선언만 있는 것은 빠짐
  - 생성된 코드(C2-4): 파일 이름이 `[cpp] generated`의 끝말로 끝나는 파일은 파싱하지만 그 함수는 넣지 않고, 그리로 가는 호출은 라이브러리 헤더처럼 바깥 호출로 셈. 기본은 protobuf와 gRPC 출력(`.pb.h`, `.pb.cc`. `.grpc.pb.h`, `.grpc.pb.cc`도 여기에 듦). `generated = []`이면 생성된 코드의 함수도 넣음
  - 여러 번역 단위(헤더)에서 보이는 함수는 USR로 하나. USR이 같아도 파일이나 줄이 다르면(프로그램마다 있는 `main`) 따로
  - 템플릿: 정의 하나가 함수 하나. 인스턴스(`Box<int>::get`)를 부르면 템플릿의 정의(`Box::get`)로 감. 명시적 특수화는 다른 정의라 다른 함수
  - 람다와 함수 안의 지역 클래스는 따로 함수가 아니고, 그 안의 호출은 감싼 함수의 것(Rust 클로저와 같음)
  - 클래스 안에서 정의한 `friend` 함수(`friend bool operator==(…) {…}`)는 둘레 이름공간의 함수(C3-2)
  - 빌드가 저장소 폴더를 `-isystem`으로 주어(CMake가 시험 타깃에 하는 것) 저장소 헤더가 시스템 헤더로 읽혀도 저장소 안 파일이면 그 함수와 호출을 넣음
- id: `타깃::이름공간::클래스::이름`(`shapes::geo::Shape::describe`). 같은 id가 둘 이상이고 매개변수 타입이 다르면 매개변수를 붙임(`shapes::geo::scale(double, int)`, const 메서드는 ` const`까지). 그래도 겹치면(한 타깃의 `static` 함수 둘, 한 타깃의 `main` 둘) `@파일`, 그다음 `#2`. 익명 이름공간은 경로에서 빠지고 내부 연결로 봄. `symbol`은 USR
- `name`: `클래스::이름`이나 `이름`. 같은 이름이 여럿이면 차례로 이름공간, 매개변수를 붙이고, 그래도 같으면 뒤에 `(타깃)`(모두 다른 타깃일 때)이나 `(파일)`
- 엣지
  - `call`: 본문의 호출 식. 함수, 멤버 함수, 연산자 오버로드, 생성자(`Square sq(2.0)`, `new T(…)`). 복사와 이동 생성자는 대부분 컴파일러가 넣은 것이라 뺌. 소멸자는 `x.~T()`로 직접 부를 때만. 범위 끝, 임시 객체, `delete`의 소멸자 호출은 엣지가 아님(C3-2). Rust 추출기도 값이 버려질 때의 `Drop::drop`을 엣지로 두지 않음. 소멸자 본문의 호출은 소멸자의 엣지
  - `dyn`(`conf: inferred`): 가상 함수 호출(한정하지 않은 `p->f()`, `r.f()`)이면 그 메서드의 저장소 안 override마다. 중간 클래스가 선언만 한 override도 사슬로 따라감. 부른 메서드 자신의 정의는 override가 있으면 `dyn`, 없으면 `call`(C3-2. 객체의 클래스가 override하면 그 정의는 불리지 않으므로). `Base::f()`처럼 한정한 호출과 값 객체(포인터나 참조가 아닌 변수, 인자, 멤버)에 부르는 호출은 `call`만
  - 템플릿 안에서 템플릿 매개변수에 기대는 호출(`max_of(v_, x)`)은 그 이름이 가리킬 수 있는 저장소 함수마다 `call`(`conf: inferred`). 이름이 저장소 밖 함수만 가리키면(`memcpy`) 바깥 호출로 셈. 매개변수에 기대는 객체의 멤버 호출(`s.size()`, `this->f()`)은 객체의 타입이 가리키는 클래스 템플릿(포인터, 참조, typedef를 거침)에서 그 이름의 메서드를 찾고, 없으면 기반 클래스에서 찾음. 인자 수가 맞는 것마다, 객체가 const면 const 메서드만 `call`(`conf: inferred`). 의존 타입의 생성(`View<Char>(p, n)`)은 인자 수가 맞는 생성자(복사, 이동 제외). 클래스가 저장소 밖이면 바깥 호출(C3-2). 객체의 타입이 템플릿 매개변수 자체(`H& h`의 `h.on_item()`)면 인스턴스가 정하므로 이름만으로 잇지 않고 못 찾은 호출(`callSites.unresolvedTypeParam`). 내장 타입, 템플릿 매개변수로의 변환(`char(c)`, `T(x)`)과 집합체 `{…}`는 함수가 없어 `callSites.conversions`
  - 매크로가 펼친 코드 안의 호출도 libclang의 AST에 있으므로 셈. 매크로를 쓴 함수의 엣지이고 위치는 매크로를 쓴 곳(C3-2에서 정함). 매크로 정의는 함수가 아님
  - 같은 두 함수 사이의 엣지는 하나(처음 것의 종류). `call`은 확실한 호출이 하나라도 있으면 `conf`가 없음. 자기 자신으로 가는 것은 가상 호출의 대상이어도 넣지 않음(Rust와 같음). `cond`는 아직 없음
- `summary`, `doc`: clang이 함수나 그 선언에 붙인 주석의 첫 문장과 첫 문단. `///`, `/** */`뿐 아니라 바로 위의 `//`, `/* */` 주석도. Doxygen의 `@brief`는 떼고, `@page`, `@file`처럼 다른 것을 설명하는 블록은 쓰지 않음
- `code`, `hash`: 정의의 처음(템플릿 머리, 반환 타입)부터 `}`까지에서 공통 들여쓰기를 뺀 것. 해시는 Rust와 같은 해시 v1(`atlas_model::hash::body_hash`)
- 커맨드: 맨 위 이름공간의 `main`마다 `실행 파일` 그룹의 `BIN` 커맨드(Rust의 실행 파일 커맨드와 같은 꼴). 이름은 그 파일을 소스로 가진 CMake 실행 파일 타깃, 아니면 파일 이름(`src/ninja.cc`면 `ninja`). 파일 이름이 `main`이면 그 파일이 든 폴더 이름(`app/main.cpp`면 `app`). CLI 커맨드(C2-3)의 경로도 같은 이름으로 시작함(C3-2).
  - 수동 진입점 지정: `atlas.toml`의 `[[commands]]`(`id`, `group`, `verb`, `label`, `root`)로 개별 핸들러 함수를 등록하거나, `[[cpp.command_registrars]]`(`function`, 0부터 시작하는 `name_arg`, `handler_arg`)로 사내 커맨드 등록 함수 패턴을 지정할 수 있음.
  - `[[cpp.command_registrars]]` 규칙(`crates/atlas-cpp/src/tcl_bridge/{reader,wrapper}.rs`)

    ```toml
    [[cpp.command_registrars]]
    function = "app::Registry::add"   # registry.add("report_timing", "설명", &report_timing_cmd)
    name_arg = 0
    handler_arg = 2
    ```

    - 맞추기: `*`는 임의의 문자열(`::`도 넘음). 패턴에 `::`가 있으면 `이름공간::클래스::이름`과, 없으면 이름만 비교하므로 어느 이름공간이나 클래스의 함수든 맞음. 여러 항목이 맞으면 먼저 적은 것 하나만 씀. 저장소 파일의 함수 본문에 있는 호출을 보고, 람다 본문은 보지 않음
    - `name_arg`, `handler_arg`: 0부터. 멤버 함수 호출의 `this`는 세지 않음
    - 이름으로 읽는 것: 문자열 리터럴, 리터럴로 펼쳐지는 `#define`, 괄호·C 캐스트·C++ 캐스트로 감싼 리터럴, 리터럴로 초기화한 `const char*` 변수. 이름 맨 앞의 `::`는 뗌
    - 비리터럴 이름(실행 중에 정해지는 변수, `std::string` 생성자 인자, `const char k[]` 배열)은 빠지고 `INFO  surfaces: 비리터럴 등록/참조 N건은 정적 추출에서 제외됨`의 N에 들어감. N은 `[cpp.app_vars]`와 `[cpp.messages]`의 비리터럴까지 합친 수
    - 핸들러로 읽는 것: `f`, `&f`, `&C::m`과 이를 캐스트한 것. 인자 위치가 범위 밖이거나 핸들러가 람다, `std::bind`, 함수 포인터 변수, 색인하지 않은 외부 함수면 알림 없이 빠지고 N에도 들어가지 않음
    - 결과: `base.commands`에 `id = "tcl:cmd:<이름>:<파일>:<줄>"`, `group = "Tcl"`, `verb = "CMD"`, `label = <이름>`, `root = <핸들러>`. `surfaces`에 `kind = "tcl_command"`(DATA-SCHEMA 13장)
  - 외부 커맨드가 없는 라이브러리: `repo-atlas build --library` 또는 `atlas.toml`의 `[repo] library = true`로 색인하면 `validate`가 `cmd_none`을 `ERROR` 대신 `WARN`으로 내려 `build`(종료 코드 0)·`pack`(HTML 뷰어는 전체 지도·검색·인스펙터로 열림)·`mcp`·`update`가 모두 정상 동작하고, `atlas_smells`는 커맨드가 0개일 때 무의미한 `unreached` 스멜을 생략함(`pack` 자체에 `--force` 우회는 없으며, `tui`는 커맨드 목록 기반이라 커맨드 0개 데이터를 열지 않음).
- HTTP와 gRPC 진입점(C2-4, `crates/atlas-cpp/src/http.rs`, 설계는 `docs/archive/result-cpp2/C2-4-design.md`). 프레임워크는 헤더 위치가 아니라 부른 선언의 한정 이름(`httplib::Server`, `crow::Crow`, `drogon::HttpAppFramework`, `boost::beast::http`)으로 알아봄
  - 라우트는 `HTTP API` 그룹 커맨드. id는 `동사 경로`, `label`은 경로, `root`는 핸들러, `reg`는 등록한 곳. Rust의 axum, actix-web 커맨드와 같은 꼴
  - cpp-httplib: `Server`의 `Get`, `Post`, `Put`, `Patch`, `Delete`, `Options`. Crow: `CROW_ROUTE`, `CROW_BP_ROUTE`의 `.methods(…)`(없으면 GET)와 `register_blueprint`로 이은 블루프린트 접두사. 등록하지 않은 블루프린트의 라우트는 넣지 않음. Drogon: `registerHandler`(동사가 없으면 ANY)와 컨트롤러의 `ADD_METHOD_TO`, `METHOD_ADD`(`/이름공간/클래스` 접두사). Boost.Beast: 라우터가 없으므로 `if` 조건에서 `req.target()`(이것으로 만든 지역 변수 포함)을 글자 그대로의 경로와 비교하는 것. 동사는 같은 `&&` 사슬의 `req.method() == verb::x`나 둘레의 `switch (req.method())`의 `case`, 없으면 ANY
  - 경로가 글자 그대로가 아니면(`base + "/x"`) 넣지 않음. 정규식 경로(`R"(/a/(\d+))"`)와 매개변수(`:id`, `<int>`, `{id}`)는 쓴 그대로
  - 핸들러: 넘긴 함수, 멤버 함수 포인터(`&C::m`, `std::bind`), 저장소 함수 하나만 부르는 람다(그 함수), 그런 람다를 담은 지역 변수. 저장소 함수를 하나도 안 부르거나 둘 이상 부르는 람다는 커맨드가 아니라 보고서의 `adapters.inlineHandlers`(`동사 경로 파일:줄`). 대체 응답(`set_error_handler`, `CROW_CATCHALL_ROUTE`)은 `FALLBACK 파일:줄`, 정적 파일(`set_mount_point`)은 `SERVICE 경로 파일:줄`로 보고만 함
  - 람다 안의 호출은 그대로 감싼 함수의 `call` 엣지. 등록 자체(`svr.Get("/x", f)`의 `f`)는 호출이 아니라 엣지가 없음. Rust도 MIR에서 확인한 클로저 본문의 직접 호출을 감싼 함수의 `call` 엣지로 이음
  - gRPC: 생성된 서비스 클래스(정적 `service_full_name()`이 있는 클래스 안의 `Service`, `WithCallbackMethod_X` 등)의 메서드를 저장소 클래스가 override하면 `gRPC` 그룹 커맨드. id는 `gRPC 서비스.메서드`, `reg`는 그 정의. 클라이언트 쪽 `StubInterface`를 override한 것(시험용 가짜)은 커맨드가 아님
  - 시험 프로그램(C2-2의 시험 타깃)의 라우트는 커맨드가 아님
  - 같은 id가 둘 이상이면 모두 넣고, 타깃이 다르면 뒤에 ` (타깃)`, 같은 타깃 안이면 ` #2`를 붙임. 보고서 `adapters.commandCollisions`에 `id 등록1 등록2 …`. 웹 뷰어(데스크톱 앱도 같음)와 터미널 화면은 C/C++ 데이터에서 동사와 경로가 같은 커맨드가 둘 이상이면 커맨드 목록, 커맨드 머리, 함수 상세의 촌수 목록에서 경로 뒤에 핸들러의 타깃을 붙임(`/orders · shop_crow`)
  - `net` 엣지(`conf: inferred`): `httplib::Client`(`ClientImpl`, `SSLClient`)의 `Get`, `Post` 등에 글자 그대로 준 URL의 경로가 라우트와 맞으면 요청한 함수에서 핸들러로. `via`는 `GET /api/orders ⇢`. 생성된 gRPC 스텁(`Stub`, `StubInterface`)의 메서드 호출(`Async`, `PrepareAsync` 접두사는 뗌)은 같은 이름의 서비스 메서드로, `via`는 `gRPC 서비스.메서드 ⇢`. 맞는 라우트가 없으면 `adapters.unmatchedRequests`
  - 스텁 인터페이스가 생성된 코드나 제외 경로에 있어도 가상 호출이면 저장소 안의 override로 `dyn` 엣지가 감
- 시험, 공개 API, 신호 처리기(C2-2, `crates/atlas-cpp/src/tests_api.rs`, 설계는 `docs/archive/result-cpp2/C2-2-design.md`)
  - 시험은 등록하는 식으로 찾음. gtest는 `MakeAndRegisterTestInfo`(`TEST`, `TEST_F`), `AddTestPattern`과 `AddTestSuiteInstantiation`(`TEST_P`, 이름 `접두사/묶음.이름/*`), `TypeParameterizedTest::Register`(`TYPED_TEST`, `TYPED_TEST_P`, 이름 `접두사/묶음/*.이름`). Catch2는 이름공간 범위의 `Catch::AutoReg`, doctest는 `regTest`. 인스턴스가 없는 `TEST_P`와 `TYPED_TEST_P`는 시험이 아님
  - `[cpp] test_macros = ["MY_TEST"]`: 저장소가 스스로 만든 시험 매크로. 그 매크로가 쓴 이름공간 범위 변수가 저장소 함수를 가리키면 그 함수가 시험 본문이고, 변수 초기값의 첫 문자열이 이름. gtest, Catch2, doctest는 이 설정 없이 찾음
  - ctest: 빌드 폴더의 `CTestTestfile.cmake`(`subdirs`로 이어진 것까지)의 `add_test`. 시험 틀의 시험이 없는 시험 프로그램이면 그 `main`에서 시작하는 시험 하나, 시험이 아닌 프로그램(같은 실행 파일을 옵션을 주어 돌림)이면 `entry`가 그 `main`. 시험 틀의 시험이 있는 프로그램은 따로 적지 않음
  - 시험 타깃: File API가 있으면 설치하지 않는 실행 파일 중 시험 틀의 시험이 있거나 ctest가 돌리는 것. 없으면 시험 본문이 있는 번역 단위를 시험 단위로 봄
  - Rust의 `Role::Test`, `Role::TestOnly`처럼 시험 본문과 시험 단위에서만 보이는 함수는 그래프(함수, 엣지, 커맨드, 허브의 부르는 곳 수)에 넣지 않음. 시험 프로그램의 `main`도 커맨드가 아님. 시험 프로그램의 HTTP 라우트(C2-4)와 시험 코드 안의 CLI 비교(C2-3)도 커맨드가 아님
  - 데이터의 `tests`: `{name, crate, framework, entry}`. `crate`는 시험 타깃, `entry`는 시험 본문(`TEST_F`는 고정 장치와 그 부모의 생성자, 소멸자, `SetUp`, `TearDown`도)에서 시험 전용 코드를 거쳐 처음 닿는 그래프 함수. `kind`는 쓰지 않음
  - 공개 API는 `FFI` 그룹 커맨드(Rust의 `extern "C"` 커맨드와 같은 꼴). id는 `동사 label`, 동사는 `C`나 `C++`, `label`은 C 연결이면 링커 이름, 아니면 한정 이름(겹치면 매개변수를 붙임), `reg`는 공개 헤더의 선언(없으면 클래스 안 선언, 그다음 표시가 붙은 선언), `desc`는 요약. 내부 연결이 아니고 `visibility("hidden")`이 아닌 그래프 함수 가운데 다음 하나에 드는 것
    - 공개 헤더에 C 연결로 선언한, 멤버가 아닌 함수
    - `visibility("default")`나 `dllexport`가 붙은 선언이 있는 함수
    - 공개 헤더의 내보내는 클래스(기본 visibility나 `dllexport`가 붙거나, `class`와 이름 사이에 매크로를 쓴 클래스)의 public 멤버 함수
  - 공개 헤더: 설치 규칙이 있는 CMake 프로젝트는 File API `installers`가 설치하는 파일과 폴더의 헤더. 설치 규칙이 없으면 `include/` 아래 헤더. CMake가 아닌 저장소는 visibility 규칙만 씀
  - 신호 처리기: 저장소 밖의 `signal`, `bsd_signal`, `sigset`, `sigaction`에 넘긴 저장소 함수. `sigaction`은 같은 함수에서 그 호출 앞의 마지막 `변수.sa_handler`나 `변수.sa_sigaction` 대입으로 처리기를 정함. `내부 트리거` 그룹의 `SIGNAL` 커맨드(Rust의 타이머처럼 저장소 안에 부르는 곳 없이 시작하는 코드), `label`은 `이름 (SIGINT, SIGTERM)`, `reg`는 처음 등록한 곳. 등록은 호출이 아니라 엣지가 없음
- C3-5에서 더한 진입점 모양(`docs/archive/result-cpp3/C3-5.md`)
  - 저장소 안에 둔 헤더 전용 라이브러리(`crates/atlas-cpp/src/vendored.rs`): 맨 위 이름공간 `CLI`, `cxxopts`, `crow`, `httplib`이 그 라이브러리의 표시 클래스와 메서드 본문(`CLI::App::add_subcommand`, `cxxopts::Options::parse_positional`, `crow::Crow::route_dynamic`, `httplib::Server::set_mount_point`)을 저장소 파일에 가지면, 그 이름공간의 함수는 설치된 라이브러리처럼 그래프에 넣지 않고 핸들러도 되지 않음. 경로가 아니라 이름으로 봄. 표시가 공개 헤더(위 "공개 헤더"의 규칙)에 있으면 그 저장소의 라이브러리라서 그대로 넣음
  - CLI: `std::map`, `std::unordered_map`(multi 포함) 이름 표를 `find`, `at`, `count`, `contains`, `[]`로 찾는 것. 매크로가 쓴 표 원소(X-macro, 초기값 안에서 `#include`하는 `.def` 파일)는 펼친 것으로 읽고 `reg`는 펼친 곳(`.def` 파일의 줄, 목록 매크로를 쓴 줄). `argv[2]` 이후의 비교는 그 둘레나 같은 `&&`에서 앞 자리(`argv[1]` … `argv[n-1]`)와 비교한 낱말이 경로 앞부분. 선언 뒤에 대입한 낱말 변수(`cmd = argv[1];`). noreturn으로 선언한 함수(`[[noreturn]]`, `__attribute__((noreturn))`, `_Noreturn`)를 부르거나 `throw`로 끝나는 가지는 `exit`처럼 끝나고 그 호출은 핸들러가 아님. CLI11 하위 명령을 앱을 받는 함수(`void add_x(CLI::App &app)`)나 하위 명령을 돌려주는 함수에서 정의하는 것
  - HTTP: Boost.Beast의 `||`로 묶은 경로, 둘레 `if (req.method() == verb::x)`의 동사, 이른 반환(`if (req.method() != verb::x) return …;`은 블록의 나머지에 동사를 주고, `if (req.target() != "/x") return …;`은 블록의 나머지를 라우트 `/x`로 함. 핸들러는 나머지가 부르는 저장소 함수 하나), 경로 표(`kRoutes.find(std::string(req.target()))`, 원소의 문자열과 비교하는 반복문. `reg`는 원소의 줄). 이름으로 넘긴 대체 응답 함수(`set_error_handler(on_error)`, `CROW_CATCHALL_ROUTE(app)(handler)`)는 `FALLBACK *` 커맨드(람다는 전처럼 보고만 함). `crow::Blueprint`를 상속한 클래스의 생성자가 `*this`에 단 라우트(접두사는 기반 초기화의 인자). gRPC 비동기 서버: 생성된 `WithAsyncMethod_X`의 `RequestX`를 부르는 저장소 함수가 `gRPC 서비스.메서드` 커맨드의 루트, `reg`는 그 호출
  - 시험: `TYPED_TEST_P`, `gtest_discover_tests`로 등록하는 gtest 프로그램, doctest `TEST_SUITE`, `TEST_SUITE_BEGIN`과 `TEST_SUITE_END`. 시험 이름은 묶음과 상관없이 `TEST_CASE`의 문자열. ctest의 옛 꼴 `add_test(이름 프로그램)`의 상대 프로그램은 그 `CTestTestfile.cmake`의 폴더에서 찾음
- `policy` 기본: `CMakeLists.txt`, `*.cmake`, `Makefile`, `meson.build`, `configure.ac`, `vcpkg.json`, `conanfile`, `.proto`가 바뀌면 전체 실행
- 보고서(`--report`): `lang`(`cpp`, 모든 번역 단위가 C면 `c`), `compileCommands`, `cmakeBuildDir`, `targetsFrom`(`cmake`, `cmake-configure`는 임시 폴더의 configure, `folders`), `targetsNote`(CMake 저장소인데 폴더 타깃을 쓴 까닭, 있을 때만), `targets`, `translationUnits`, `skippedUnits`(저장소 밖이나 제외), `jobs`, `failedUnits`, `unitsWithErrors`, `errors`(처음 20), `files`, `functions`, `templateFunctions`, `edges`, `inferredEdges`, `callSites`(`repo`, `external`, `indirect`는 함수 포인터, 변수, 람다, `dependent`, `unresolved`, `copies`, `conversions`, `unresolvedTypeParam`. 헤더의 함수는 그 헤더를 읽은 번역 단위마다 셈), `unresolvedCallSites`(처음 200, `파일:줄 호출`), `summaryMissing`, `hubs`, `unreached`, `adapters`(`routes`, `rpcs`, `subcommands`, `unmatchedRequests`, `inlineHandlers`, `commandCollisions`. 키는 Rust 보고서와 같고, Rust처럼 늘 씀. `commandCollisions`는 없으면 쓰지 않음), `testsApi`(`tests`는 시험 틀마다 시험 수, `testsWithoutEntry`, `testFunctions`, `testOnlyFunctions`, `testTargets`, `api`, `signalHandlers`, `unmatched`는 함수를 찾지 못한 시험 등록)
- 데이터의 `repo.lang`(C1-3)은 형식에 들어온 뒤 `crates/atlas-cpp/src/lib.rs`의 `repo_record` 한 곳에서 채움
- 히스토리(C3-1, `crates/atlas-cpp/src/history.rs`): `--commits A..B`, `--last N`, `--append <데이터> [--to <커밋>]`는 Rust(2.7)와 같은 뜻이고 같은 변경분, `since`, 거부 조건을 씀. 결과는 같은 범위를 `--commits`로 한 번에 만든 것과 같음
  - 커밋마다 임시 git worktree(`$TMPDIR/repo-atlas-wt-<저장소 경로의 해시>-cpp`) 하나에서 차례로 꺼내 색인함. 폴더가 git 저장소 안의 하위 폴더면 worktree 안의 같은 하위 폴더를 씀. `--jobs`는 Rust처럼 동시에 색인할 커밋 수가 아니라 단일 build와 같은 파싱 프로세스 수. 캐시가 있으면 둘째 커밋부터는 파싱할 번역 단위가 적고, 커밋을 나눠 돌리면 나눈 곳마다 처음 커밋을 모두 파싱해야 하기 때문
  - 커밋마다 컴파일 명령을 찾는 차례: `--compile-commands`나 `[cpp] compile_commands`(저장소 안 경로이고 그 커밋에 있으면 그 커밋의 파일, 아니면 주어진 파일을 다시 씀), 그 커밋의 `compile_commands.json`이나 `build/compile_commands.json`, 그 커밋의 `CMakeLists.txt`를 configure, 저장소 폴더에 있지만 커밋되지 않은 컴파일 명령(`bear -- make`로 만든 것). 저장소 폴더를 가리키는 파일을 다시 쓸 때는 경로를 worktree로 옮기고 그 커밋에 없는 파일의 항목은 뺌. 저장소 안의 커밋되지 않은 빌드 폴더(명령의 `directory`) 아래 경로는 그대로 둠
  - CMake configure: 빌드 폴더는 worktree 경로로 정한 `$TMPDIR/repo-atlas-cmake-<해시>`이고 `[cpp] build_dir`는 쓰지 않음(사용자의 체크아웃용이라서). `[cpp] cmake_args`는 씀. configure가 읽는 것(CMake 인자, `CC`, `CXX`, `CFLAGS`, `CXXFLAGS`, `CPPFLAGS`, `LDFLAGS`, `PATH`, 추적하는 모든 파일 경로, `CMakeLists.txt`와 `*.cmake`와 `*.in`과 CMake 프리셋 파일의 내용)의 해시를 빌드 폴더에 적어 두고, 같으면 configure하지 않고 그 컴파일 명령을 다시 씀. 파일을 더하거나 지운 커밋은 `file(GLOB)` 때문에 다시 configure함. 이 밖의 이름을 `configure_file`로 읽는 저장소는 그 파일만 바뀐 커밋에서 configure를 건너뜀
  - 진행은 커밋마다 `[i/N] sha 초 (컴파일 명령을 얻은 방법, 캐시에서 n, 새로 파싱 m) 제목`을 stderr에. 요약에 스냅샷 수, 모든 커밋의 캐시 합, 컴파일 명령을 얻은 방법별 커밋 수
- 파싱 캐시(C3-1, `crates/atlas-cpp/src/cache.rs`): 번역 단위 하나의 파싱 결과를 디스크에 두고, 컴파일 명령과 읽은 파일이 같으면 다시 파싱하지 않음. 단일 build와 히스토리 모두 기본으로 씀. `--cache-dir <폴더>`(기본은 사용자 비공개 캐시 폴더: Unix `$XDG_CACHE_HOME/repo-atlas/cpp-cache` 또는 `~/.cache/repo-atlas/cpp-cache`, Windows `%LOCALAPPDATA%\repo-atlas\cpp-cache`, 부모 `0700`), `--no-cache`. 빌드는 지우지 않음. 더는 읽지 않는 항목은 `repo-atlas cache prune`(v0.8.0, 아래)으로 지움
  - 열쇠: 캐시 형식, 추출 버전(`EXTRACT_VERSION`, v0.8.0), libclang 버전과 ABI, `exclude`와 `[cpp] generated`, 번역 단위의 저장소 안 경로, 컴파일 명령, 소스 파일 내용. worktree와 빌드 폴더의 경로는 자리표시로 바꿔 씀(다른 체크아웃의 같은 커밋도 맞음). 실행 파일의 내용 해시와 프로그램 버전은 들어가지 않으므로(v0.8.0), 아래 상수가 같으면 따로 빌드한 실행 파일이나 새 판도 이전 항목을 그대로 씀
  - 손으로 올리는 상수: 같은 입력에서 추출 결과(`RawTu`)의 내용이나 뜻이 바뀌면 `EXTRACT_VERSION`, `.r28` 항목의 배치나 열쇠의 뜻이 바뀌면 `FORMAT`(`FORMAT_NUMBER`, `MAGIC`과 함께), `SG01` 파일의 배치가 바뀌면 `shard_gather::FORMAT_VERSION`. 안 올리면 옛 결과가 조용히 쓰임
  - v0.7에서 v0.8로 올릴 때 한 번: v0.7의 항목은 열쇠에 실행 파일 해시가 있어 맞지 않으므로 첫 빌드가 모두 다시 파싱함. v0.7에서 만든 `--shard-queue` 폴더와 `SG01` 파일도 거부되므로 새 큐 폴더를 쓰고 `SG01`을 다시 만듦. 옛 항목은 `cache prune`으로 지움
  - `cache prune`이 기본으로 지우는 것: 캐시 폴더의 옛 형식(`.r1`–`.r27`) 항목, 열쇠에 실행 파일 해시가 있던 `.r28` 항목, 더 낮은 `EXTRACT_VERSION`의 항목(`.cache-meta.json`의 `obsoleteSalts`), 그리고 옆 `<cache_dir>-pch` 폴더의 같은 옛 매니페스트(`.json`, `.h`, `.hpp`). 남기는 것: `.pch`, 뒤 판의 항목(`.r29` 이상), 다른 libclang의 항목, 쓰는 중일 수 있는 임시 파일(`.tmp.<pid>.<n>`), 캐시가 만들지 않은 파일. `--dry-run`은 양만 보임
  - `cache prune --all`: `.pch`와 임시 파일, 지금 쓰는 항목까지 두 폴더를 모두 지움. 지우기 전에 두 폴더를 모두 살펴 캐시 파일이 아닌 것이 하나라도 있으면 아무것도 지우지 않음. 이 캐시를 쓰는 빌드가 없을 때만 씀. 어느 쪽이든 심볼릭 링크를 따라가지 않고, `--cache-dir`이 없으면 기본 폴더의 부모가 심볼릭 링크이거나 사용자 전용(`0700`)이 아닐 때 지우지 않고 오류로 끝남
  - 읽기 전용 점검(v0.9.0): 셋 다 캐시를 고치거나 폴더를 만들지 않음. `--cache-dir`이 없으면 기본 폴더를 보고, 폴더가 없으면 `exists: false`. `--format text|json`
    - `cache stats`: 항목의 수와 크기를 종류(`byKind`)와 열쇠 소금(`bySalt`)별로, PCH는 매니페스트와 가리키는 곳이 없는 `.pch`(`orphanPchFiles`)까지 셈. libclang을 읽지 않음
    - `cache verify [--deep]`: 지금 쓰는 항목과 PCH 매니페스트를 검사함. 옵션이 없어도 결과마다 압축을 풀어 빌드가 읽는 만큼 읽어 봄. `--deep`은 그 안에 따로 압축된 LLVM IR까지 풀어 형식을 확인함(더 느림). `corruptEntries`(`path`, `reason`)가 있으면 종료 코드 1, 심볼릭 링크인 캐시 폴더나 항목은 따라가지 않고 2
    - `cache inspect <폴더> --compile-commands <CDB>`: 빌드하기 전에 번역 단위마다 캐시에 맞을지를 봄. `--config`, `--symlinks`, `--include-root`, `--path-map`, `--clang-resource-dir`, `--cache-errors`는 빌드와 같게 줌. `--no-ir` 빌드는 열쇠가 달라 맞지 않음. `missReasons`는 `noEntry`(소스나 명령이 바뀐 것 포함), `depModified`, `depMissing`, `shadowed`(앞선 폴더에 같은 이름의 헤더가 생김), `errorCachedExcluded`(`--cache-errors`로 저장한 오류 항목), `excludedDepChanged`, `corruptEntry`, `sourceUnreadable`. 정적 섀도 스캔은 매크로 전개 `__has_include(MACRO)`나 미포함 존재 프로브 대상 파일 삭제를 추적하지 않으므로 해당 헤더 변경 시에는 `--no-cache`나 `cache prune --all`로 갱신함
  - 한 열쇠에 결과를 16개까지 두고, 결과마다 그 파싱이 읽은 파일(소스 파일이 `#include`로 읽은 헤더와 `-include`, `-imacros`, 시스템 헤더까지)과 그 내용 해시를 둠. 읽은 파일이 모두 같은 내용일 때만 그 결과를 씀. 읽은 파일 목록은 libclang의 전처리 기록(`detailed_preprocessing_record`)으로 얻음. 이 기록을 켜도 C/C++ 고정 사례 다섯과 lz4, leveldb, ninja의 데이터와 보고서는 전과 바이트 단위로 같음
  - 찾지 못한 `#include`가 있는 번역 단위와 libclang이 읽지 못한 번역 단위는 기본으로 두지 않음(뒤에 그 이름의 파일이 생기면 결과가 달라지므로). `build --cache-errors`(v0.5.7)는 이 둘도 캐시에 두고 읽음. 없던 헤더를 만든 뒤에는 옵션 없이 빌드하면 다시 파싱함. 파싱 중 worker가 죽은 번역 단위는 이 옵션이 있어도 두지 않음
  - 메모리 상한 `--max-rss <크기>`(v0.5.7, `build`와 `update`): Linux의 `VmRSS`를 보고 커진 worker를 새로 띄우고 동시에 파싱하는 수를 줄임. 소프트 상한이라 번역 단위 하나가 예산보다 크면 하나씩 진행하며 상한을 넘을 수 있음. 크기는 바이트 수나 `K`/`M`/`G`/`T`(`B`, `iB`를 붙여도 됨, 1024의 거듭제곱, `1.5G` 가능). Linux가 아니면 경고 후 무시함
  - 데이터는 캐시가 있든 없든 같음(`crates/atlas-cpp/tests/history.rs`가 히스토리를 캐시 없이, 빈 캐시로, 찬 캐시로, `Append`로 만들어 비교함). 보고서에는 `cache`(`hits`, `parsed`, `stored`, `notStored`, 히스토리는 모든 커밋의 합)가 더해지고 `--no-cache`면 없음. 새로 파싱한 빌드가 캐시에서 `cache prune`이 지울 옛 항목을 찾으면 그 수를 `obsoleteEntries`에 쓰고 stderr에 한 번 알림(v0.8.0. 실행마다 한 번만 셈, PCH는 세지 않음, 0이면 쓰지 않음)
  - **대규모 저장소 분할 색인 (`--shard K/N`, `--shard-queue`, `--merge-shards`, v0.7.0)**:
    - 정적 분할: 미리 만든 같은 `compile_commands.json`과 공용 `--cache-dir`로 `--shard 0/N` … `--shard (N-1)/N`을 병렬 실행해 캐시를 채움. 분배 방식은 `--shard-by mod|group|cost|block`: `cost`(LPT)와 `block`(연속 구간)은 `--cost-profile <파일>`(이전 빌드나 `--estimate --cost-profile-out`으로 생성)과 불변 CDB만 사용해 실행 중 소스·캐시 상태와 무관하게 결정적으로 분할함
    - 동적 작업 큐: `--shard-queue <공유 폴더> --cache-dir <공유 캐시>`로 여러 워커가 비용이 큰 번역 단위부터 선점(`claims/<idx>.claim`)하고 `.r28` 페이로드 검증 기준으로 완료를 판정함. 워커가 중단된 뒤에는 기존 워커가 모두 멈춘 상태에서 `--reclaim-claims`로 미완료 claim과 미게시 lock을 정리해 재개함
    - 분산 부분 병합(`SG01`): `--shard K/N --shard-by block --shard-gather-out <파일>`로 샤드별 부분 `Gather`를 기록한 뒤, 마지막에 `--merge-shards <파일|폴더>…`로 검증·순차 병합해 단일 빌드와 바이트 단위로 같은 `atlas-data.json`과 `--diagnostics-out`을 만듦(문맥·인덱스 오류는 즉시 거부, 헤더·캐시가 바뀐 stale 구간만 자동 재수집)
    - 사전 추정(`--estimate`): 파싱과 출력 파일 예약 없이 번역 단위 수·휴리스틱 비용·(프로파일이 있으면) 예상 파싱 시간·(기존 `--cache-dir`와 `libclang`이 있으면) 캐시 메타데이터 적중 건수를 추정함(`--report` JSON, `--cost-profile-out` 출력 지원)
    - PCH 실효성 통계: 일반 빌드·`--shard`·`--pch-warm` 보고서에 `pch`(`PchStats`: 종류별 재사용/컴파일/실패/시간/크기, 소비 TU 수, 폴백 사유, 비효율 그룹 플래그)가 기록됨
    - 바이너리 캐시(`ABIN` v1): `--bin-cache`로 빌드 직후 사용자 캐시 폴더(`$XDG_CACHE_HOME/repo-atlas/atlas-bin` / `%LOCALAPPDATA%\repo-atlas\atlas-bin`)에 무손실 섹션 시크 바이너리 캐시를 즉시 생성할 수 있고(`--no-bin-cache`로 비활성), 읽기 명령(`triage`, `gate`, `cdb slice`, `update`)은 원본 SHA-256 일치 시 자동으로 `ABIN` 캐시를 재사용함. `mcp`와 `diff-data`는 캐시 없이 JSON을 바로 읽음(`.abin` 파일을 직접 주는 것은 됨)
    - `#include` 누락·파싱 실패 번역 단위는 `--cache-errors`가 없으면 캐시에 저장되지 않아 최종 빌드에서 다시 파싱됨
  - **다른 절대 경로 워크스페이스 간 캐시 공유**: 캐시는 체크아웃 루트(`\u0001R`)와 도구가 직접 CMake configure한 빌드 폴더(`\u0001B`)만 자리표시로 치환함. 기존 외부 `compile_commands.json`을 읽을 때는 `cmake_build`가 없으므로 DB 안의 옛 경로는 `--path-map`으로 접근 가능한 경로에 맞추고, `--include-root`와 `--clang-resource-dir`은 `--path-map`과 별도로 키에 직접 들어가므로 작업 공간마다 같은 경로를 써야 캐시가 맞음. 또한 캐시 적중에는 캐시 형식과 `EXTRACT_VERSION`, `libclang` 버전, 유효 인자, 소스와 의존 파일 내용이 모두 일치해야 함. 실행 파일은 같은 것이 아니어도 됨(v0.8.0)
  - **스파스 뷰(일부 디렉터리만 쓰기 가능, 나머지는 심볼릭링크 베이스라인)**: 기본 `--symlinks resolve`는 링크가 저장소 밖 베이스라인으로 풀려 스코프 외로 제외되므로 **`--symlinks keep`**을 사용함(`keep`에서도 캐시가 링크 대상 파일의 실제 내용 해시를 검사하므로 대상이 바뀌면 안전하게 무효화됨). 저장소 안에 링크되지 않은 외부 공용 트리는 `--include-root label=/path`로 함께 색인하고(결과 경로 `@label/…`), 헤더 탐색용 `-I`는 컴파일 명령에 포함해야 함
- **비-git VCS (Perforce 등) 지원 범위**:
  - git 저장소가 아니면 보고서에 `sourceInput.gitState: "unknown"`, `head: null`, 기본 커밋 `worktree`가 기록되지만 단일 스냅샷 색인과 분석 기능은 그대로 동작함: `build --snapshot-id P4:<CL> --snapshot-label "<라벨>"`, `update`(작업 트리 delta, `atlas.toml` 재사용), `diff-data base.json head.json`(서로 다른 CL 스냅샷 비교), `diff <file>`(파일 내부 히스토리 비교용; 단일 스냅샷은 범위가 0..0), `mcp`, `pack`, `validate`, `gate`, `cdb`, `ingest-coverage`, `ingest-profile`, `ingest-history --format p4|json`.
  - git이 꼭 필요한 기능은 단일 데이터 안에 다중 커밋 이력을 생성하는 `build --commits`/`--last`/`--append`뿐임.
  - Perforce 파일 변경 이력 주입(`--input`은 파일 경로 필수, stdin `-` 미지원):
    ```bash
    p4 filelog //depot/proj/... > filelog.txt
    repo-atlas ingest-history atlas-data.json --input filelog.txt --format p4 --strip-prefix //depot/proj/ -o metrics.json
    ```
    직접 만든 JSON을 넣을 때는 `--format json`(배열 또는 `{"files": [{"file": "src/a.cc", "commits": 12, "linesAdded": 100, "linesDeleted": 40, "authors": 3, "lastChanged": "2026-12-01", "owners": ["alice"]}]}`; 필수 `file`·`commits`, 나머지 선택; `--owners-root`는 `owners`가 비어 있을 때만 `OWNERS` 적용).
- 프로파일 넣기(`ingest-profile`, v0.5.7에서 더한 것)
  - `perf script` 텍스트: `--format perf-script`, 또는 `perf`·`auto`에서 자동 판별. RHEL 8의 perf 4.18 출력도 읽음. `perf.data` 바이너리는 종료 코드 2로 거부하므로 `perf script -i perf.data > perf.txt`로 바꿔 줌
  - DHAT: `pps`를 쓰는 v2와 함께 Valgrind 3.16의 v1(`dhatFileVersion: 1`, `aps`)을 읽음
  - `--root <함수 id|커맨드 id|라벨|심볼|이름>`: 호출 사슬에서 가장 바깥쪽 root부터 아래만 남기고 비율과 통계도 남은 사슬로 계산함. `folded`, `perf script`, `firefox`, `dhat`에서 쓰고, 사슬이 없는 `perf report --stdio`와 `json`은 종료 코드 2. 여러 번 줄 수 있고, `--root-if-stacks`는 사슬이 있는 입력에만 적용함(v0.8.0)
  - 입력 파일마다 유효한 기록이 0건이면(`--root`로 남은 것이 0건인 경우 포함) 기존 사이드카를 고치지 않고 종료 코드 2. 기록은 있지만 맞는 함수가 없으면 `mappedRecords: 0`과 `unmappedSample`을 씀
- `diff`(C3-1): C/C++ 데이터(`repo.lang`이 `c`나 `cpp`)면 마지막 줄의 시험 명령이 웹과 터미널 화면과 같은 ctest 명령(`ctest --output-on-failure \` 다음 줄에 `-R '^(Calc\.Mul|…)$'`, 전체 실행이면 `ctest --output-on-failure`). `--format json`은 `nextest` 대신 `ctest` 키. 엔진의 `Diff::test_command`가 고르고 Rust 데이터는 전과 바이트 단위로 같은 nextest 명령
- 아직 없는 것: `--scip`과 feature 옵션은 C/C++ build가 받지 않음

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

`repo-atlas build --statechart <폴더>`가 pstack statechart 스킬 산출물과 사람이 쓴 trace.json을 읽어 데이터의 선택 항목 `statechart`(DATA-SCHEMA 11장)를 만듦. 조인 키는 TLA+ action 이름. graph.dot의 엣지 라벨과 SPEC.tla의 정의에 그대로 남아 있음. 읽는 코드는 `crates/atlas-extract/src/statechart.rs`.

### 4.1 폴더

| 파일 | 필수 | 읽는 것 |
|---|---|---|
| `SPEC.tla` | 필수 | `---- MODULE 이름 ----`, `VARIABLE`/`VARIABLES`, action, 규칙 |
| `graph.dot` | 필수 | 상태와 전이. TLC `-dump dot,actionlabels` 형식 |
| `trace.json` | 필수 | action, 상태 변수, 규칙을 코드에 잇는 표 (4.2) |
| `SPEC.cfg` | 선택 | `INVARIANT` 줄 |
| `report.md` | 선택 | 버그 경로 |
| `chart.mmd`, `view.mjs` | 읽지 않음 | 사람이 읽는 라벨이라 action 이름을 되찾을 필요가 없음. graph.dot에 이미 있음 |

- action: 줄 맨 앞에서 시작하는 정의(`Name ==`, `Name(a, b) ==`, `LOCAL Name ==`) 가운데 본문(들여 쓴 다음 줄 포함, 문자열과 주석 제외)에 `'`나 `UNCHANGED`가 있는 것. 명세에 적힌 순서. `Next`처럼 action을 `\/`로 묶기만 하는 정의는 빠짐
- 규칙: `INVARIANT`/`INVARIANTS` 뒤의 이름. SPEC.tla의 `\* INVARIANT TypeOK` 같은 주석 줄과 SPEC.cfg에서 읽고, 명세에 정의가 없으면 `tla_invariant_unknown`
- 상태: graph.dot의 노드. `id`는 노드 이름, `label`은 노드 라벨에서 `/\`를 떼어 변수 하나에 한 줄. `style`에 `filled`가 있으면 시작 상태. `cluster_legend`로 시작하는 subgraph(TLC 범례)는 건너뜀
- 전이: graph.dot의 엣지. action은 엣지 `label`에서 `(` 앞까지. 같은 전이가 여러 번 나오면 하나로 셈
- 버그 경로: report.md에 TLC 오류 경로(`State 1: <Initial predicate>`, `State 2: <Put line 24 ...>`, 그 아래 `/\ 변수 = 값`)가 있으면 상태마다 graph.dot에서 변수 값이 같은 노드를 찾음. 없으면 `버그 경로: Put -> Replicate -> Delete` 같은 줄(`Bug path:`, `→`, `,`도 됨)을 시작 상태에서 따라감. 위반한 규칙은 `Invariant 이름 is violated` 문장에서 읽음

### 4.2 trace.json

JSON 객체 하나. 최상위 키는 `actions`, `variables`, `invariants`만 쓰고 셋 다 선택.

```json
{
  "actions": {
    "Put": ["put_object", "engine_put", "wal_append"],
    "Replicate": {
      "functions": ["repl_enqueue", "rust-analyzer cargo strata-core 0.9.0 engine/Engine#apply_replicated()."],
      "note": "리더의 복제 큐에서 팔로워의 gRPC 핸들러까지"
    }
  },
  "variables": { "leader": ["strata_core::Engine (리더의 WAL과 LSM)"] },
  "invariants": { "NoResurrection": ["purge", "lsm::tests::compaction_purges_expired_tombstones"] }
}
```

- `actions`: action 이름 → 구현 함수 목록, 또는 `{functions, note?}`. 함수는 데이터의 함수 `id`나 SCIP 심볼(`symbol`)로 씀. 데이터의 마지막 스냅샷에서 `id`를 먼저 찾고, 없으면 심볼을 찾음. 같은 함수가 두 번 나오면 한 번만 넣음. trace.json에 없는 action은 구현 함수가 없는 것으로 들어가 경고(`sc_action_unmapped`)가 됨
- `variables`: 상태 변수 이름 → 그 상태를 담는 코드를 사람이 읽는 문장으로. 함수와 맞춰 보지 않음
- `invariants`: 규칙 이름 → 검사 함수(`id`나 심볼) 또는 테스트 이름(`tests[].name`). 함수로 먼저 찾고, 없으면 테스트로 찾음
- 이름(action, 변수, 규칙)은 SPEC.tla에 있어야 함

### 4.3 오류

아래 오류가 하나라도 있으면 데이터를 쓰지 않고 `ERROR 코드 문장`을 줄마다 보인 뒤 종료 코드 2로 끝남.

| 코드 | 뜻 |
|---|---|
| `sc_file_missing` | SPEC.tla, graph.dot, trace.json 가운데 없는 파일 |
| `tla_module_missing` | `MODULE` 줄이 없음 |
| `tla_invariant_unknown` | `INVARIANT`의 이름이 명세에 정의되어 있지 않음 |
| `dot_syntax` | graph.dot을 읽을 수 없음 (괄호, 따옴표, 문장 형식) |
| `dot_label_missing` | 엣지에 action 이름이 없음 |
| `dot_action_unknown` | 엣지의 action이 명세의 action이 아님 |
| `trace_json` | trace.json의 JSON 형식, 모르는 키, 값의 형식이 틀림 |
| `trace_action_unknown`, `trace_variable_unknown`, `trace_invariant_unknown` | trace.json의 이름이 명세에 없음 |
| `trace_fn_unknown` | 데이터에 없는 함수(또는 테스트) |
| `bug_state_unknown` | 버그 경로의 상태와 변수 값이 같은 노드가 graph.dot에 없음 |
| `bug_step_unknown` | 버그 경로의 단계가 graph.dot의 전이가 아니거나 정할 수 없음 |
| `bug_invariant_unknown` | 위반한 규칙이 명세의 규칙이 아님 |

만든 데이터는 그다음 `validate`(DATA-SCHEMA 8장, 11장)를 거침.

### 4.4 명령

- `repo-atlas build <작업 폴더> --statechart <폴더> ...`: 추출과 함께 상태 차트를 넣음
- `repo-atlas build --data <atlas-data.json> --statechart <폴더> [--out <파일>] [--report <파일>]`: 이미 있는 데이터에 상태 차트만 넣거나 바꿈. `--out`이 없으면 같은 파일에 씀. 목업처럼 작업 폴더 없이 만든 데이터에 씀
- `--append`: 새 커밋을 붙여도 데이터에 있던 `statechart`는 그대로 남음. `--statechart`를 함께 주면 새로 만든 차트로 바꿈(새 커밋이 없을 때도)
- 보고: 화면 출력 끝에 `상태 차트 이름: 상태 n, 전이 n, action n, 규칙 n, 버그 경로 k단계`, 구현 함수가 없는 action, 어느 커맨드에서도 닿지 않는 함수가 있는 action, 전이가 없는 action, 검사 함수나 테스트가 없는 규칙. `--report`의 JSON에는 `statechart` 키로 같은 내용(DATA-SCHEMA 11장)이 들어가고, 상태 차트가 없으면 이 키가 없음
- 경로 밖 판정: 마지막 스냅샷에서 구현 함수의 촌수 목록이 비었으면(어느 커맨드의 핸들러에서도 호출 엣지로 닿지 않음) 그 action을 경로 밖으로 봄. 엔진의 촌수 계산을 그대로 씀

### 4.5 화면

- 데이터에 `statechart`가 있을 때만 `상태 차트` 탭이 생김(주소 `#chart`). 없으면 화면은 이 기능이 생기기 전과 같음
- 상태와 전이는 그래프 지도와 같은 레이아웃 엔진(`crates/atlas-layout`)으로 그림. 층은 시작 상태에서 몇 걸음인지. Mermaid나 dagre가 필요 없음
- 전이(action 이름)를 누르면 구현 함수를 가장 많이 품은 커맨드의 그래프 지도로 가서 그 함수들에 보라색 테를 두름. 어느 커맨드에서도 닿지 않으면 전체 저장소 지도로 감. 구현 함수가 없는 전이는 차트에 남아 그 사실을 보임
- 함수 상세에 "이 함수가 구현하는 전이"와 그 함수가 지키는 규칙. 전이를 누르면 차트로 돌아가 그 전이를 고름
- "버그 경로 강조"를 켜면 report.md의 상태와 전이가 차트에서 빨갛게 보이고, "버그 경로의 함수를 그래프 지도에서 보기"는 그 단계들의 구현 함수를 지도에 칠함
- 차트 아래에 action별 구현 함수, 구현 함수가 없는 action, 경로 밖 함수가 있는 action, 버그 경로 단계, 규칙, 상태 변수

고정 사례는 `fixtures/statechart-strata/`(strata 목업의 기준 스냅샷 사본에 함수 하나를 더하고 상태 차트를 넣음). 손으로 쓴 정답은 같은 폴더의 `expected.json`.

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
  - 실제 저장소 넷은 정답 목록(`watch/expected/`)과 감시에서 맞춤(7.5). 핸들러 함수가 없는 진입점은 보고서 `inlineHandlers`의 줄과 맞춤
- 호출 엣지: 무작위 50개 수동 확인 정확도 95% 이상
  - 표본: `node scripts/watch.mjs --edge-sample`이 감시 대상 넷의 엣지 전부에서 고정 seed(20261125, mulberry32)로 50개를 뽑고, 대상과 종류마다 층화 표본(call 8, dyn 4, mw 4, spawn과 chan과 net은 전부)도 뽑아 `edge-sample.json`에 씀. 엣지마다 부르는 함수에서 불리는 함수 이름이 나오는 줄을 붙임
  - 판정: 사람이 그 줄과 둘레 코드를 읽음. call은 그 자리의 호출(또는 값으로 넘긴 함수)이 그 함수로 풀리는지, 조건 라벨은 같은 종류의 모든 호출 지점을 감싼 공통 분기인지, spawn은 그 호출이 spawn 인자 안인지, chan과 net은 보내는 쪽과 받는 쪽이 같은 메시지 타입이나 같은 RPC인지, mw는 핸들러가 그 미들웨어가 감싼 라우터에 있는지. dyn은 그 자리의 trait 호출이 그 구현으로 바로 갈 수 있는 값이 프로그램 안에 있는지를 봄. `Arc<T>`, `&T` 같은 전달용 구현을 거쳐서만 닿는 구현은 "건너뜀", 닿을 수 없으면 "틀림"
  - 결과와 판정 이유는 `docs/archive/RESULT-rust-10-edges.md`
  - 엣지 규칙 중 정확도 때문에 둔 것: 부르는 함수의 crate와 구현의 crate를 함께 담는 프로그램이 없으면(어느 workspace 패키지도 두 crate에 모두 의존하지 않으면, `cargo metadata`의 일반 의존성 기준) 그 구현으로 dyn 엣지를 잇지 않음. `#[cfg(test)] mod tests;`로 다른 파일에 둔 시험 모듈의 함수도 그래프에서 뺌
- 미해결 호출 비율과 inferred 엣지 비율을 보고서에 명시
  - 호출식: syn이 찾은 함수 호출과 메서드 호출(`f(…)`, `x.m(…)`) 중 그래프 함수 안에 있는 것. 매크로 인자 안은 syn이 풀지 않아 세지 않음. SCIP가 함수가 아닌 것으로 푸는 것(`Some(x)`, 튜플 구조체 만들기)은 호출이 아니라 뺌. 보고서 `callSites`에 나눠 셈: `workspace`(색인에 정의가 있는 workspace 함수), `external`(다른 crate와 std), `local`(변수나 인자에 담은 클로저와 함수 값), `noSymbol`, `noDefinition`, `noDefinitionDerived`
  - 미해결 호출(`unresolvedCalls`) = `noSymbol` + `noDefinition`. `noSymbol`은 이름 자리에 SCIP 심볼도 지역 변수도 없는 호출로, 거의 이번 빌드에서 꺼진 `cfg` 아래 코드(rust-analyzer가 분석하지 않음). `noDefinition`은 workspace 패키지의 심볼인데 색인 어디에도 정의가 없는 것으로, derive나 다른 매크로가 쓴 impl(`#[derive(Clone)]`의 `clone`), `include!`로 넣은 생성 코드. 그중 `#[derive]`가 만든 표준 trait(`Clone`, `Copy`, `Debug`, `Default`, `Eq`, `Hash`, `Ord`, `PartialEq`, `PartialOrd`) impl이고 그 타입 정의에 해당 derive가 있는 호출의 몫을 `noDefinitionDerived`로 따로 셈(`unresolvedCalls`와 `unresolvedCallRatio`의 정의는 그대로)
  - 닿는 함수와 닿지 않는 함수: `reached`는 base 스냅샷에서 커맨드에서 닿는 그래프 함수 수, `reachedRatio`는 `reached` / `functions`(소수 넷째 자리). `libTraitFunctions`는 `libTrait`이 붙은 함수 수. `unreached`는 base 스냅샷에서 어느 커맨드에서도 닿지 않는 함수를 나눈 것으로 `{total, library, underLibrary, nowhere, libraryTraits, outsideWorkspace, outsideWorkspaceCrates?, nowhereBreakdown}`. `library`는 라이브러리가 부르는 구현, `underLibrary`는 그 구현에서만 닿는 함수, `nowhere`는 나머지(validate `fn_unreachable`이 세는 것), `libraryTraits`는 `library`를 trait 경로마다 센 것(많은 순), `outsideWorkspace`는 `nowhere` 가운데 실행 파일·cdylib·staticlib 타깃이 없고 workspace 안 어느 패키지도 의존하지 않는 라이브러리 crate(workspace 밖에서 쓰는 라이브러리)에 속한 함수 수, `outsideWorkspaceCrates`는 그 crate 이름 목록(없으면 쓰지 않음). `nowhereBreakdown`은 `nowhere` 함수를 테스트(`tests[].entry`)와 Cargo 예제(`kind = "example"`, 표준 `examples/`와 manifest 사용자 경로 모두, 예제 helper 경유 포함) 루트에서 추가 순회해 나눈 것으로, 루트 수집이 완료되면 `scope: "complete"`와 겹치지 않는 네 범주 개수(`testOnly`, `exampleOnly`, `testAndExample`, `unreached`, 합이 `nowhere`) 및 정렬된 함수 ID 목록(`testOnlyFunctions`, `exampleOnlyFunctions`, `testAndExampleFunctions`, `unreachedFunctions`)을 적고, 활성 테스트·예제 타깃이나 하위 모듈이 색인·소스에서 빠져 루트 정보가 불완전하면 `scope: "unknown"`과 `missingRoots`만 적고 네 범주와 ID 목록은 미집계로 둠. dev 의존으로만 쓰이는 라이브러리 crate의 함수는 시험 지원 코드(`Role::TestOnly`)로 그래프에서 뺌(`workspace.json`에 `dev_deps`가 있을 때). `workspaceCrates`, `graphCrates`, `excludedCrates`는 전체 workspace member 수, 공개 그래프에 남은 crate 수, 제외된 crate별 사유(`devOnly`, `configExcluded`, `noIndexDocuments`, `testOnly`, `noGraphFunctions`)와 소속 테스트·helper 수를 기록함
  - 진입 함수가 없는 시험과 HTTP 클라이언트 요청: `testsConstOnly`는 `testsWithoutEntry` 가운데 저장소의 비시험 `const`, `static`, 타입(enum variant 포함)을 참조하는 시험의 몫(`testsWithoutEntry`와 검사 경고 `test_entry_empty`의 정의는 그대로). `adapters`의 HTTP 클라이언트 요청 대조는 URL 글자에 바깥 호스트(루프백과 `{변수}` 제외)가 있는 요청을 `externalRequests`로, URL을 글자로 읽지 못해 경로가 빈 요청을 `unknownUrlRequests`로 나누고, `unmatchedRequests`에는 저장소 안 라우트와 맞출 수 있는데 못 맞춘 요청만 남김
  - `unresolvedCallRatio` = `unresolvedCalls` / `callSites.total`, `inferredEdgeRatio` = inferred 엣지 / 전체 엣지. 둘 다 소수 넷째 자리. 자리마다 `파일:줄 이름 (no symbol|no definition)`은 `unresolvedCallSites`
- 질문 세트 top-5 적중률 80% 이상
- 네트워크 차단 상태에서 콘솔 에러 0, 외부 요청 0
- 로컬에서 첫 화면 3초 이내, 노드 클릭 반응 100ms 이내

### 스냅샷 소스 식별

빌드 요약과 JSON 보고서의 `sourceInput`은 소스를 읽은 체크아웃의 Git HEAD, 변경 상태, 파일 수, SHA-256을 기록한다. Git이 없는 입력은 상태가 `unknown`이다. 변경 여부는 무시된 파일을 제외한 Git 작업 트리 전체를 기준으로 한다. SHA-256은 그래프 조립기가 실제로 읽은 텍스트의 정규화된 상대 경로와 바이트로 계산한다. Rust에서는 테스트 입력 등 읽힌 보조 파일도 포함되고, C/C++에서는 함수 본문 등을 얻기 위해 읽은 파일이 포함된다. 빌드 플래그, 외부 컴파일러 입력과 읽히지 않은 파일은 별도 범위다. 같은 경로에서 다른 내용을 읽으면 해시는 `null`이다. 지도를 공유할 때 해당 보고서를 함께 보관하면 커밋 전 결과도 구별할 수 있다.

### Rust 소멸 경로 확인

Rust 소스에서 일반 `repo-atlas build`를 실행하면 활성 제품 라이브러리·바이너리의 컴파일러 중간 표현(MIR)을 함께 수집한다. 구체적인 소유 값이 정리되는 경로와 워크스페이스의 수동 `Drop::drop` 구현을 대응시킬 수 있으면 호출 트리에 `implicit Drop (추론)`이 표시된다. 정상 반환뿐 아니라 언와인드에서만 실행될 수 있는 정리도 포함한다.

`--report`의 `implicitDropMir`에서 수집한 Cargo 타깃, 실패한 타깃과 원인을 확인할 수 있다. `complete`는 대상 타깃의 MIR 수집이 끝났다는 의미다. 타입이나 호출자를 특정할 수 없는 소멸은 빠질 수 있다. 외부 `--scip`을 입력한 빌드는 `unavailable`과 사유를 기록한다.

`implicitDropResolution`은 심볼에 대응시킨 결과를 보여 준다. `normalEdges`는 정상 경로에서도 가능한 쌍, `unwindOnlyEdges`는 언와인드에서만 가능한 쌍이다. `resolvedEdges`는 두 수의 합이다. 같은 소멸자를 호출할 수 있는 반환 지점이 여러 개여도 호출자마다 한 번만 센다.

## 7. 실제 저장소 감시

공개 Rust 저장소 몇 개를 고정한 커밋에서 `repo-atlas build`로 돌리고, 수치를 기준과 비교한다. 커밋이 고정되어 있으므로 수치가 바뀌면 추출기(어댑터, 엣지 규칙, 테스트 찾기)나 툴체인이 바뀐 것이다.

| 파일 | 내용 |
|---|---|
| `watch/targets.json` | 대상 목록(이름, 저장소 주소, 40자리 커밋, cargo workspace 폴더, 보는 어댑터)과 허용 범위 |
| `watch/baseline.json` | 대상마다 기준 커밋, 기준을 만든 도구(repo-atlas 커밋, 툴체인, rust-analyzer), 수치, 커맨드 id 목록 |
| `scripts/watch.mjs` | 받기, 색인, 비교. Node만 씀(npm 패키지 없음) |
| `.github/workflows/watch.yml` | 손으로 돌리는 CI 작업(Actions 탭의 Run workflow). 정기 실행은 없음 |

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
node scripts/watch.mjs --reuse --edge-sample  # 엣지 확인용 표본을 <out>/edge-sample.json에 씀(6장)
```

대상마다 하는 일:

1. 받기: 작업 폴더(`--work`, 기본 `$XDG_CACHE_HOME/repo-atlas-watch`)의 `repos/<이름>`에 빈 저장소를 만들고 `git fetch --depth 1`로 그 커밋만 받음. 이미 있으면 받지 않고 checkout만 함
2. 의존성: `cargo fetch --locked`. 대상 저장소의 `target/`은 지우지 않아 두 번째부터 빌드 스크립트와 proc-macro를 다시 빌드하지 않음
3. 색인과 추출: `repo-atlas build <폴더> --report`. 툴체인은 이 저장소 `rust-toolchain.toml`의 channel을 `RUSTUP_TOOLCHAIN`으로 줘서, 대상 저장소의 툴체인 파일 대신 씀(`--toolchain`으로 바꿈)
4. 검사: `repo-atlas validate --format json`으로 경고를 코드별로 셈
5. 진입점: `watch/expected/<이름>.json`이 있으면 커맨드와 `inlineHandlers`를 그 목록과 맞춤(7.5)

- cargo와 git은 `CARGO_HTTP_USER_AGENT="repo-atlas-build (generic client)"`로 돎
- 작업 폴더나 결과 폴더가 이 저장소 안이면 시작하지 않음(종료 2). 대상 저장소의 코드가 커밋되지 않게 하려는 것
- `--reuse`: 결과 폴더에 같은 커밋으로 만든 데이터와 보고서가 있으면 색인하지 않고 비교만 함. 허용 범위를 고쳐 볼 때 씀

### 7.3 수치와 허용 범위

| 키 | 출처 |
|---|---|
| `files`, `functions`, `edges.<종류>`, `inferredEdges`, `commands`, `tests`, `testsWithoutEntry`, `summaryMissing`, `traitDeclarations`, `hubThreshold`, `unresolvedCalls` | `build --report` |
| `callSites` | 보고서 `callSites.total` |
| `inferredEdgePct`, `unresolvedCallPct` | 보고서 `inferredEdgeRatio`, `unresolvedCallRatio`를 백분율로(소수 둘째 자리) |
| `entrypoints.missing`, `entrypoints.handler`, `entrypoints.extra` | 정답 목록과 맞춘 결과(7.5)의 놓침, 핸들러 다름, 더 찾음 수 |
| `hubs`, `unreadable`, `unparsed`, `handlerCandidates`, `configMissingRoots`, `adapters.unmatchedRequests`, `adapters.inlineHandlers` | 보고서 목록의 길이 |
| `adapters.routes`, `adapters.rpcs`, `adapters.subcommands`, `adapters.exports`, `adapters.unknownMessages` | 보고서 `adapters` |
| `commandGroups.<묶음>`, `testKinds.<종류>`, `condEdges`(조건이 붙은 엣지) | 데이터에서 셈 |
| `validate.errors`, `validate.warnings.<코드>` | `validate --format json` |
| `commandIds` | 기준과 지금의 커맨드 id 집합에서 더해지고 빠진 수 |

- 걸린 시간은 수치에 넣지 않음(부하에 따라 바뀜). 표에만 보임
- 허용 범위는 `targets.json`의 `thresholds`. 키 그대로인 항목이 먼저, 없으면 `edges.*`처럼 `*`로 끝나는 것 중 가장 긴 것, 그것도 없으면 0. 대상 항목에 `thresholds`를 두면 그 대상만 덮어씀
- 차이의 절댓값이 `abs` 이하이거나 기준값의 `rel` 배 이하이면 "허용", 넘으면 "바뀜". 지금 값: 커맨드, 커맨드 묶음, 커맨드 id, 어댑터, 진입점, 테스트, 검사 오류, 공통 유틸 기준은 0. 두 비율(`inferredEdgePct`, `unresolvedCallPct`)은 0.1%p. 엣지는 3 또는 1%, 나머지는 2 또는 1%
- 기준을 만든 커밋과 지금 커밋이 다르면 그것도 "바뀜" 한 줄로 셈
- 종료 코드: 0 모두 기준 안, 1 바뀐 대상이 있거나 정답 목록의 진입점을 놓친 대상이 있음(`--update`일 때도), 2 오류(받기, 의존성, 빌드 실패, 기준 수치 없음, 잘못된 인자). 오류와 바뀜이 함께 있으면 2

### 7.4 결과와 기준 고치기

- 화면에는 대상마다 같지 않은 항목의 표(항목, 키, 기준, 지금, 차이, 허용, 판정), 더해지거나 빠진 커맨드 id, 대상별 요약, 단계별 시간(받기, 의존성, 색인, 추출, build 전체)이 나옴
- 결과 폴더(`--out`, 기본 `<work>/out`): `watch-report.md`(같은 표), `watch-report.json`(수치와 시간 전부), 대상마다 데이터 `<이름>.json`, 보고서 `<이름>.report.json`, 명령 기록 `<이름>.log`. CI는 `watch-report.md`를 작업 요약에도 붙이고, 데이터 JSON(대상 코드가 들어 있음)은 빼고 올림
- 추출기를 일부러 바꾼 커밋에서는 `--update`로 기준을 다시 쓰고, `watch/baseline.json`의 바뀐 수치마다 이유를 그 커밋의 결과 문서에 씀

### 7.5 진입점 정답 목록

- `watch/expected/<대상>.json`: 대상 저장소의 라우터 정의(axum `Router`, actix-web `App`과 `scope`, 속성 라우트), tonic 서비스 impl, clap 정의(빌더, derive, 빌드할 수 있으면 `--help`), Cargo.toml의 실행 파일을 사람이 읽고 쓴 진입점 목록. `read`에 읽은 곳을 적음
- 항목마다 `group`, `verb`, `path`(경로나 서브커맨드), 핸들러 함수가 있으면 커맨드 `id`와 `handler`(데이터의 함수 id), 정의 위치 `at`(파일:줄), 등록 위치 `reg`. 핸들러 함수가 없는 진입점(그 자리 클로저, 라이브러리 서비스)은 `id` 대신 보고서 `inlineHandlers`의 줄 그대로인 `inline`과 이유 `why`
- `outOfScope`: 진입점이지만 어댑터가 다루지 않는 것과 이유(clap이 더하는 `help`, `std::env::args`를 손으로 나누는 인자 처리, 채널에서도 받는 타이머 루프). 세지 않고 표에 수만 보임
- 맞추기: `id` 항목은 그 id의 커맨드가 있어야 하고 루트 함수가 `handler`와 같아야 함. `inline` 항목은 `inlineHandlers`에 그 줄이 있어야 함. 없으면 "놓침", 루트가 다르면 "핸들러 다름", 목록에 없는 커맨드와 인라인 줄은 "더 찾음"
- 놓침이나 핸들러 다름이 하나라도 있으면 종료 1. 세 수는 기준 수치(`entrypoints.*`)에도 들어가 더 찾음이 늘어도 "바뀜"
- `featureCases`(선택, 지금은 `watch/large/`의 uv와 qdrant 목록만): 기본이 아닌 feature로 색인했을 때 달라지는 정답. 항목마다 `features`(이름 목록), `why`, `replaces`(빠지는 항목의 `id`나 `inline` 값), `entries`(더하는 항목, 형식은 위와 같음). 데이터의 `index.features`에 `features`가 모두 있거나(`--features`에 준 이름 그대로) `index.allFeatures`이면 그 경우를 씀. 기본 feature로 만든 데이터에는 쓰지 않으므로 `entries`는 그대로 기본 feature의 정답. `scale-real.mjs`가 읽고, `watch.mjs`는 읽지 않음(네 대상의 목록에는 없음)
- 정답 목록은 대상의 고정 커밋에서 씀(`commit`). 커밋을 옮기면 목록도 다시 읽고 고칠 것. `--expected <폴더>`로 다른 목록을 줄 수 있음

### 7.6 큰 저장소 측정

감시(7장 앞부분)와 따로, 색인에 10분 안팎이 드는 큰 저장소에서 단계마다 시간과 최대 메모리를 잰다. 결과는 `docs/archive/RESULT-rust-10.md`(10-3, uv)와 `docs/archive/RESULT-rust-11.md`(11-3, qdrant).

| 파일 | 내용 |
|---|---|
| `scripts/scale-real.mjs` | 대상을 `--work` 폴더에 받고 단계마다 벽시계 시간과 프로세스 트리의 최대 RSS를 잼. 결과는 `<work>/out/<대상>/scale-report.{json,md}` |
| `watch/large/<대상>-expected.json` | 큰 저장소의 진입점 정답 목록. 형식과 맞추는 법은 7.5와 같음. `scale-real.mjs`가 build 단계의 데이터와 보고서로 맞춰 표 아래에 보임(목록의 `commit`이 대상과 같을 때만) |

| 대상 | 저장소 | 커밋 | 보는 것 | 더 드는 것 |
|---|---|---|---|---|
| uv | astral-sh/uv | `cb44dfa` (2026-11-10) | clap derive CLI, 실행 파일 일곱 | |
| qdrant | qdrant/qdrant | `09bb4ca` (2026-11-11) | actix-web 속성 라우트 99개, tonic 서비스 11개(rpc 101개, 텔레메트리 래퍼), clap 도구 둘, 실행 파일 열하나 | 빌드 스크립트의 prost-build가 `protoc`을 부름(`PROTOC`이나 `PATH`). 없으면 시작하지 않음 |

```
node scripts/scale-real.mjs --work ~/scale --target qdrant                         # 기본 단계 전부
node scripts/scale-real.mjs --work ~/scale --target qdrant --steps jobs --jobs 2   # history와 같은 커밋을 --jobs 2로
node scripts/scale-real.mjs --work ~/scale --target qdrant --steps index           # rust-analyzer 설정마다 색인
node scripts/scale-real.mjs --work ~/scale --target uv --steps build --features self-update,render   # feature를 켜고
```

- `--features`, `--all-features`, `--no-default-features`: build, history, jobs 단계의 `repo-atlas build`에 그대로 넘기고, index 단계에서는 rust-analyzer 설정에 `cargo.features`와 `cargo.noDefaultFeatures`를 더하고 `build --scip`에 같은 옵션을 줌. 결과는 `<work>/out/<대상>-features-<이름들>`에 따로 쓰고, 진입점은 정답 목록의 `featureCases`(7.5)를 넣어 맞춤

- 단계: clone, fetch, build, validate, pack, history(`--commits HEAD~3..HEAD~1`와 `--append`), jobs, index, tui, web, desktop. jobs와 index는 색인을 여러 번 더 하므로 `--steps`로 줄 때만 돎
- jobs: history 단계와 같은 커밋을 `--jobs N`으로 만들어 `history-jN.json`에 쓰고, `--jobs 1`의 `history.json`과 바이트 단위로 같은지 적음. rust-analyzer가 N개 동시에 뜨므로 메모리도 N배 가까이 듦
- index: `rust-analyzer scip`을 설정마다 돌려(`--index <a,b>`로 고름) SCIP을 만들고 `build --scip`으로 데이터와 보고서(`data-index-<설정>.report.json`)를 만든 뒤, 기본 설정과 함수, 엣지, 커맨드, 테스트 수와 한쪽에만 있는 엣지 수를 견줌. 설정은 `--config-path`로 주는 LSP 설정 JSON(`default`, `no-test`, `no-build-scripts`, `no-test-no-build-scripts`)과 `--num-threads 8`(`threads-8`)
- `--config-path`에서 rust-analyzer 1.99.1의 `scip`이 따르는 것과 따르지 않는 것: `cfg.setTest: false`는 따름. `cargo.buildScripts.enable: false`와 `procMacro.enable: false`는 따르지 않음(SCIP이 바이트 단위로 같음). 빌드 스크립트는 `cargo.buildScripts.overrideCommand: ["true"]`(아무것도 내지 않는 명령)로만 끌 수 있음
- `repo-atlas build`는 이 설정을 쓰지 않음. qdrant에서 재 보니 데이터를 그대로 두고 빨라지는 설정이 없었음. `--num-threads`는 같은 시간, `setTest: false`는 21% 빠르지만 테스트가 모두 빠지고, 빌드 스크립트를 끄면 빌드된 target에서는 같은 시간이고 빈 target에서만 33% 빠르지만 proc-macro가 펼친 함수와 엣지가 빠짐. `scip` 시간의 90%는 rust-analyzer가 한 스레드로 SCIP을 쓰는 구간(`docs/archive/RESULT-rust-11.md`의 11-3 절 7장)

### 7.7 C/C++ 대상 (C3-3)

감시는 Rust 대상 넷과 함께 C/C++ 대상 다섯을 돌린다. `watch/targets.json`의 항목에 `lang: "cpp"`를 두면 C/C++ 대상이다. 주소, 커밋, 빌드 단계는 그 대상의 정답 파일(`answer`, 기본 `watch/cpp/<이름>.json`, 형식은 `watch/cpp/README.md`)에서 읽는다.

| 이름 | 저장소 | 커밋 | 빌드 준비 | 보는 것 |
|---|---|---|---|---|
| lz4 | lz4/lz4 | `4e51256` (2026-11-11) | `make clean`, `bear -- make -j8` | C, Makefile, main, 신호 처리기, 공개 C API |
| leveldb | google/leveldb | `bb74ef7` (2026-10-08) | CMake configure와 `ninja -C build` | 가상 호출, argv 비교 CLI, 공개 API |
| ninja | ninja-build/ninja | `1a8fee2` (2026-11-03) | CMake configure와 `ninja -C build` | `{"이름", 함수}` 표의 CLI 도구, 인라인 핸들러, 신호 처리기 |
| curl | curl/curl | `f16e78e` (2026-11-11) | File API 쿼리와 CMake configure(빌드하지 않음) | 큰 C 저장소(번역 단위 234, 함수 3,153), 공개 C API 100 |
| rocksdb | facebook/rocksdb | `46d8a26` (2026-11-11) | File API 쿼리와 CMake configure(빌드하지 않음) | 큰 C++ 저장소(번역 단위 402, 함수 17,944), 가상 호출, spawn과 chan, 공개 C API 1,793 |

대상마다 하는 일:

1. 받기: Rust 대상과 같음(`git fetch --depth 1`). git은 `GIT_HTTP_USER_AGENT="repo-atlas-build (generic client)"`로 돎
2. 빌드 준비: 정답 파일 `build.steps` 가운데 `git clone` 단계를 뺀 것을 차례로 저장소 폴더에서 `sh -c`로 돌림(단계마다 30분, `stepMinutes`로 바꿈). 컴파일 명령 파일은 `build.compileCommands`의 첫 낱말(`build/compile_commands.json`). 같은 커밋과 같은 단계로 만든 기록(`<work>/repos/<이름>.steps.json`)과 컴파일 명령 파일이 있으면 단계를 다시 돌리지 않고 `git clean`도 하지 않음(빌드 폴더를 그대로 씀)
3. 색인과 추출: `repo-atlas build <폴더> --lang cpp --compile-commands <파일> --jobs N --report`. N은 `--jobs`, 대상의 `jobs`, 없으면 4
4. 검사: `repo-atlas validate --format json`
5. 정답 대조: `node scripts/cpp-compare.mjs <정답> <데이터> --report <보고서> --stage all --json <out>/<이름>.compare.json`. 놓친 항목이 있어도(종료 1) 오류가 아니고, 수가 기준 수치(`answer.*`)와 같은지만 봄. 알고 있는 놓침(leveldb의 가상 호출 6곳, ninja의 자유 `operator==`)이 고쳐지면 "바뀜"으로 나오므로 그 커밋에서 `--update`로 기준을 고침

수치는 7.3의 표에 더해 `translationUnits`, `failedUnits`, `unitsWithErrors`, `templateFunctions`, `unreached`, `indirect.sites`, `indirect.unresolved`와 `answer.*`(cpp-compare `--json` 결과의 모든 수, 목록은 길이)를 씀. `unresolvedCalls`는 보고서 `callSites.unresolved`. 새 키의 허용 범위는 `answer.*`, `translationUnits`, `failedUnits`, `unitsWithErrors`가 0이고 나머지는 7.3과 같음.

시간과 메모리:

- 모든 대상(Rust 포함)의 `repo-atlas build`를 200ms마다 `/proc`로 보아 본 프로세스, 자식 프로세스의 합(rust-analyzer, C/C++ 파싱 프로세스), 프로세스 트리 전체의 최대 RSS를 재고, 앞뒤의 1분 부하 평균을 적음. 시간과 메모리는 기준 수치에 넣지 않음(부하에 따라 바뀜)
- 한도: `limits.<lang>.minutes`를 넘으면 build를 멈추고 오류(종료 2), `limits.<lang>.memoryMB`를 넘으면 그 대상이 "바뀜"(종료 1). 대상의 `timeoutMinutes`, `memoryLimitMB`가 덮어씀. Rust는 전처럼 40분이고 메모리 한도가 없음. C/C++ 기본은 20분, 3GB이고 rocksdb는 60분, 8GB
- `watch-report.md`: 요약 표와 대상별 표는 Rust 대상과 같은 꼴. 그 아래 "C/C++ 정답 대조"(대상마다 함수, 엣지, 커맨드, 시험, 공개 API, 신호 처리기, 라우트, 간접 엣지, 호출 표본의 찾음/정답)와 "C/C++ 시간과 메모리"(받기, 빌드 준비, 파싱, 합치기, build 전체, 프로세스 수, 본 프로세스, 파싱 프로세스 합, 최대 메모리, 한도, 부하). Rust 대상의 "시간" 표에도 최대 메모리와 부하 칸이 있음
- `--lang rust`나 `--lang cpp`로 한 언어의 대상만 돌림

준비: libclang 18(`LIBCLANG_PATH`), cmake, ninja, bear(lz4), curl이 configure에서 찾는 OpenSSL, zlib, zstd, libpsl, nghttp2의 개발 헤더. 큰 저장소 둘의 측정값과 줄인 것은 `docs/archive/result-cpp3/C3-3.md`.

### 7.8 컴파일러로 직접 호출 대조

```bash
CARGO_TARGET_DIR=~/atlas-oracle-target node scripts/oracle.mjs ~/work/project ~/work/maps/project/atlas.json
```

- 지도의 `index`에 적힌 Cargo feature로 lib·bin을 컴파일한다. `index`가 없으면 기본 feature를 쓴다. rustdoc JSON으로 소스의 함수와 이름을 맞추고, rustc MIR에서 지도에 있는 두 함수 사이의 직접 호출을 모은다.
- 호출자와 피호출자가 같은 방향의 엣지가 있으면 종류와 관계없이 한 쌍을 찾은 것으로 센다. 누락은 두 함수 ID와 소스 위치를 보인다. 종료 코드는 0 새 누락 없음, 1 새 누락 있음, 2 입력이나 컴파일 오류.
- `--known-missing <파일>`에 `caller`, `callee`, `reason`을 가진 JSON 배열을 주면 그 쌍은 알려진 누락으로 표시한다. `caller`와 `callee`는 지도 함수 ID다.
- `scripts/check.sh`는 검사 중인 트리의 `repo-atlas`를 빌드해 자기 지도를 만들고 `target/check/oracle/`에서 대조한다. dyn 호출 후보, 함수 값, 추론 엣지의 정밀도는 비교 범위 밖이다.

### 7.9 repo-atlas로 자기 성능 회귀 찾기

앞 릴리스보다 `mcp`가 느려졌거나 7.8의 검사 뒤에 도는 `scripts/eval_perf.py` 게이트가 실패했을 때, 어느 함수가 원인인지 자기 지도로 좁힌다. Linux에서 돌린다.

1. 좋은 태그와 의심되는 체크아웃에서 각각 지도를 만든다.

   ```bash
   repo-atlas build ~/work/good --out good.json
   repo-atlas build ~/work/bad --out bad.json
   ```

2. 의심되는 실행 파일(`$BAD`, 심볼이 있는 릴리스 빌드)의 읽은 바이트를 재고, 도구를 되풀이해 부르는 동안 서버를 프로파일한다. `pgrep`은 `eval_perf.py`가 `validate`를 마치고 서버를 띄운 뒤에 찾는다.

   ```bash
   python3 -B scripts/eval_perf.py --exe "$BAD" --atlas bad.json --iters 30 --gate-io --gate-startup-io --out perf.json
   python3 -B scripts/eval_perf.py --exe "$BAD" --atlas bad.json --iters 2000 --out /dev/null &
   until pid=$(pgrep -f 'repo-atlas mcp bad.json'); do sleep 0.1; done
   perf record -g -p "$pid" -o mcp.data
   perf script -i mcp.data > mcp.perf
   ```

3. 샘플을 지도의 함수에 맞춘다. 실행 파일의 크레이트 이름은 `repo_atlas`이고 지도의 크레이트 id는 `atlas_cli`라서 이름을 먼저 바꾼다. 한 함수 아래만 보려면 `mcp.perf`에 실제로 나오는(인라인되지 않은) 함수를 골라 `--root <함수>`를 더한다.

   ```bash
   sed -i 's/repo_atlas::/atlas_cli::/g' mcp.perf
   repo-atlas ingest-profile bad.json --input mcp.perf --format perf-script --out metrics.json
   ```

4. `repo-atlas mcp bad.json --metrics metrics.json`을 에이전트에 붙여 `atlas_hotspots`로 뜨거운 함수를, `atlas_trace`로 그 함수를 부르는 경로를 본다. 두 지도의 호출 그래프 차이는 따로 견준다.

   ```bash
   repo-atlas diff-data good.json bad.json --format json
   ```
