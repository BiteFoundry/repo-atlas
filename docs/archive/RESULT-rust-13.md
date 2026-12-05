# Rust 전환 13단계 결과: clap 중첩 이름, 여러 문장 분기의 핸들러, MCP 도구

계획: `docs/PLAN-rust-13.md`. 측정은 2026-11-26, 이 저장소의 개발 VM(8코어, 31GB)에서 함.

## 진행

- 세 묶음을 stackbite Seat의 Claude 작업자 셋이 각자 git worktree(시작 커밋 `954a2b8`)에서 나란히 진행함. 작업자가 첫 화면(폴더 신뢰 확인)을 넘긴 10:32 무렵부터 끝 보고까지 13-1은 10:52, 13-3은 10:59, 13-2는 11:04(UTC)
- 13-1, 13-2, 13-3 차례로 main에 옮김(cherry-pick). 충돌은 `crates/atlas-extract/src/adapters.rs`와 README의 고정 사례 표
  - 13-1과 13-2: 13-1의 `clap_tree`와 13-2의 `shared_calls`, `block_handler`가 같은 자리에 들어감. 둘 다 둠. clap 분기를 커맨드로 만드는 고리는 13-1의 이름(겹침을 `#2`로 남김)과 13-2의 핸들러 규칙을 함께 씀
  - 13-3: 13-3은 그때 규칙(마지막 호출)을 `arm_handler`로 옮겨 MCP에서 불렀음. 합칠 때 이 함수가 13-2의 `block_handler`를 부르게 바꿈. README는 두 줄을 모두 둠
- 합친 뒤 고친 것 하나(아래 "합친 뒤 고친 것")

## 기준

| 묶음 | 기준 | 결과 |
|---|---|---|
| 13-1 clap 중첩 이름과 묶음 | 합성 고정 사례, atlassian `--help` 말단 61개의 이름, 묶음 커맨드 없음, 조용한 겹침 없음, uv와 감시 넷 | 지킴. `fixtures/extract-clap`. 합친 main에서 atlassian 61개 이름 모두 맞음, argv[0]로 고르는 `confluence` 커맨드 줄도 61개 모두. 묶음 커맨드 2에서 0, 겹침 0 |
| 13-2 여러 문장 분기의 핸들러 | 합성 고정 사례, atlassian에서 틀린 11개, uv 90, qdrant 224, 감시 넷 | 지킴. `fixtures/extract-arms`. 11개 중 5개가 맞는 핸들러, 6개가 이유 있는 인라인(13-2 결과의 표). 감시에서 tokio-console `gen-config`가 커맨드가 되어 정답 목록과 기준을 고침 |
| 13-3 MCP 도구 어댑터 | 합성 고정 사례, atlassian `tools/list`와 맞춰 누락 0, 다른 저장소 데이터 그대로 | 지킴. `fixtures/extract-mcp`. 도구 37개 모두 찾음(커맨드 13, 인라인 24). uv, qdrant, mdBook 데이터가 바이트 단위로 같음 |

## 합친 뒤 고친 것

13-2의 규칙으로 MCP 분기를 다시 보니 `get_board_issues`의 핸들러가 인자를 읽는 `Args::optional_i64`가 됨. 분기가 `let sprint_id = args.optional_i64("sprint_id")?;`로 인자를 읽고 마지막 값 `Ok(json!({…, "sprint_id": sprint_id, …}))`에 그 이름을 쓰는데, 같은 `match`의 다른 분기는 이 함수를 부르지 않아 공통 단계로 빠지지 않았음.

atlassian은 도구 이름으로 나누는 `match`가 셋(인자 검사, 캐시를 읽는지 판단, 실행)이고 인자 검사 `match`도 같은 함수를 부름. 그래서 MCP 어댑터는 공통 단계를 `"tools/call"`에서 닿는 도구 이름 `match` 모두의 분기에서 세게 함(`adapters.rs`의 `arm_handler_shared`, `mcp.rs`). clap 쪽은 전처럼 그 분기의 `match` 하나에서 셈. `docs/BUILD-GUIDE.md` 2.2에 적음.

| atlassian MCP | 13-3 단독(옛 규칙) | 13-2와 합친 직후 | 고친 뒤 |
|---|---|---|---|
| 커맨드 | 13 | 14 | 13 |
| 인라인 | 24 | 23 | 24 |
| 핸들러가 캐시 갱신 같은 뒤처리 함수 | 11 | 0 | 0 |
| 핸들러가 인자 읽기 함수 | 0 | 1(`get_board_issues`) | 0 |

고친 뒤 커맨드 13개의 핸들러는 모두 `AtlassianClient`의 API 메서드(`get_myself`, `list_transitions`, `add_issue_comment`, `set_issue_parent`, `move_page` 등). `get_board_issues`는 마지막 값이 `if offline { 캐시 } else { API }`로 고른 `page`를 쓰므로 인라인. MCP 밖 커맨드는 고치기 전과 같음(비교함). `fixtures/extract-mcp`의 정답도 그대로(`scripts/check.sh` PASS).

## atlassian 전과 후

같은 SCIP(`atlassian.scip`, v0.8.7)으로 `954a2b8` 실행 파일(전)과 합친 main(후)을 돌림. 정답 목록(CLI 122개, MCP 37개)은 작업 폴더에만 두고 커밋하지 않음.

| 항목 | 전 | 후 |
|---|---|---|
| 커맨드 | 74 | 145 |
| HTTP API | 29 | 29 |
| CLI | 44 | 102 |
| MCP | 0 | 13 |
| 인라인 줄(`inlineHandlers`) | 15 | 45(CLI 20, MCP 24, TIMER 1) |
| `atlassian` 말단 61개 중 이름 맞음 | 37 | 61 |
| `confluence` 말단 61개 중 이름 맞음 | 0 | 61 |
| 말단 122개 중 이름과 핸들러가 정답 목록과 같음 | 30 | 120 |
| 묶음 커맨드(`daemon`, `alias`) | 2 | 0 |
| 이름 겹침 | 조용히 하나만 남음 | 0 |
| MCP 도구 37개 중 찾음 | 0 | 37 |

정답 목록과 다른 2개는 두 커맨드 줄의 `sites default`. 13-1이 정답 목록을 쓸 때 인라인으로 적었고, 13-2 규칙은 `AppConfig::set_default_site`를 고름. 분기 코드(`cli.rs` 4095줄)는 `cfg.set_default_site(&id)?`로 기본 사이트를 바꾸고 나머지는 확인, 저장, 출력이라 새 값이 맞음.

화면: 합친 main으로 만든 atlassian 페이지(1,854,000바이트)를 Chromium headless로 세 번 열어 커맨드 목록이 그려질 때까지 1,260, 1,213, 1,212ms(부하 평균 1.3). 전 페이지는 1,213ms. 콘솔 오류 0, 바깥 요청 0. 목록의 커맨드 버튼 145개, `MCP` 그룹 13개.

## 합친 뒤 확인

- `scripts/check.sh` PASS, `scripts/check-desktop.sh` PASS(세 묶음과 합친 뒤 고친 것을 모두 넣은 main)
- 웹 화면: 고정 사례 다섯의 화면 비교 항목 1,060개가 11단계 기준(`base11-*.json`)과 모두 같음
- 실제 저장소 감시: 네 저장소 모두 기준 안(종료 0), 진입점 놓침 0, 핸들러 다름 0. tokio-console은 13-2가 고친 기준(커맨드 11, 인라인 0)과 같음
- uv(`uv.scip`): 정답 90 중 90, 핸들러 다름 0. qdrant(`qdrant.scip`): 정답 224 중 224, 핸들러 다름 0. uv, qdrant, mdBook의 데이터가 `954a2b8` 실행 파일의 것과 바이트 단위로 같음
- 잠금 파일: 루트 146개 모두 2026-11-11 이전 판이고 바뀌지 않음. 새 고정 사례 셋(`extract-clap`, `extract-arms`, `extract-mcp`)은 바깥 crate 0개
- 한국어 문서: `slop_scan.py --info` WARN 0

## 남은 것

- MCP 인라인 24개 중에는 마지막 값을 `let` 이름으로 만든 분기가 있음. 예: `transition_jira_issue`는 `let executed = client.transition_issue(…)`의 결과로 `payload`를 만들어 돌려줌. 지금 규칙은 이런 값을 그 자리에서 만든다고 보아 추측하지 않음. `payload`가 어느 `let`에서 왔는지 따라가면 커맨드로 만들 수 있음
- rmcp를 쓰는 실제 저장소는 색인해 보지 않음(고정 사례의 흉내로만 확인). `ToolRouter::with_route`로 손으로 만든 라우터, `#[serde(tag = "method")]` enum으로 나누는 서버는 아직 못 찾음
- clap 빌더(`Command::new`)로 만든 중첩 이름은 전과 같음(이번에 고친 것은 derive)
- 커맨드가 145개로 는 atlassian 페이지에서 터미널 화면과 데스크톱 앱은 따로 재지 않음

## 13단계 13-1 clap 중첩 이름과 묶음 결과

계획: `docs/PLAN-rust-13.md`의 13-1. 작업 폴더는 worktree `wt13-1`(브랜치 `s13-1`, 시작 커밋 `954a2b8`). 측정은 2026-11-26 10:40부터 10:50까지 개발 VM(8코어, 메모리 31GB)에서 했고, 13-2와 13-3이 같은 VM을 쓰던 때다. 비교의 "전"은 main의 release 실행 파일(`954a2b8`과 코드가 같음)을 복사해 같은 입력으로 돌린 값이다.

### 1. 기준 판정

| 기준 | 결과 |
|---|---|
| 합성 고정 사례의 정답과 같음 | 맞춤. `fixtures/extract-clap`에서 CLI 커맨드 23개, 인라인 2개, 이름 겹침 1개가 `tests/clap.rs`의 손으로 쓴 정답과 같음. 시작 커밋 실행 파일로는 CLI 16개이고 `tool page`, `tool daemon` 같은 묶음이 커맨드가 되며 `tool list`, `tool start`처럼 위 단계 이름이 빠짐(확인함) |
| atlassian `--help` 말단 61개를 모두 찾고 이름이 맞음 | 맞춤. 61개 중 이름이 맞는 것 37개에서 61개로(커맨드 51, 인라인 10) |
| 묶음 커맨드 없음 | 맞춤. `atlassian daemon`, `atlassian alias`가 커맨드였던 것이 0개 |
| 조용히 버려지는 이름 겹침 없음 | 맞춤. 이번 데이터에서 겹침 0개(`commandCollisions` 없음). 전에는 `atlassian view` 등 같은 id가 여럿 생겨 하나만 남았음(아래 3장) |
| uv 정답 90개, qdrant 224개 | 맞춤. 둘 다 놓침 0, 핸들러 다름 0, 더 찾음 0. 데이터와 보고서가 전과 바이트 단위로 같음 |
| 감시 넷 그대로이거나 바뀐 것마다 이유 | 그대로. `watch.mjs` 종료 0, 네 대상 모두 "모든 항목이 기준과 같음", 진입점 놓침 0. 같은 작업 폴더에서 전 실행 파일로도 돌려 네 대상의 데이터와 보고서가 바이트 단위로 같음. `watch/baseline.json`은 고치지 않음 |
| mdBook | 데이터와 보고서가 전과 바이트 단위로 같음 |
| `scripts/check.sh` PASS | 맞춤(5장) |

### 2. 바꾼 것

#### 2.1 clap 나무 (`crates/atlas-extract/src/syntax.rs`)

- `Variant::holds`: variant가 아래 단계를 품을 수 있는 타입. 튜플 variant의 필드 타입, `#[command(subcommand)]`나 `#[command(flatten)]`이 붙은 이름 있는 필드의 타입. `Box`, `Option`, `Arc`, `Rc`는 벗김
- `ClapType`(새로): `#[derive(Parser)]`, `#[derive(Args)]` struct와 Parser enum. `#[command(name)]`, `#[command(subcommand)]` 필드와 `#[command(flatten)]` 필드의 타입
- variant 이름에 enum의 `#[command(rename_all = "…")]`를 씀(clap의 이름 여덟 가지). 없으면 전처럼 kebab-case

#### 2.2 이름 짓기 (`crates/atlas-extract/src/adapters.rs`)

- `clap_tree`(새로): Parser 타입에서 시작해 enum과 enum을 잇는 나무를 만들고, enum마다 그 enum까지 가는 길(위 단계 이름 목록)을 모두 구함. flatten은 이름을 더하지 않음. 한 enum에 길은 64개까지, 돌아오는 길은 따라가지 않음
- 분기 이름: 둘러싼 분기가 있으면 그 분기가 고른 variant의 enum, 없으면 분기가 고른 첫 variant의 enum에서 길을 찾음. 길마다 커맨드 하나(같은 핸들러와 등록 위치). 길을 모르는 enum(어느 Parser에서도 닿지 않음)과 빌더 분기는 전과 같음
- 한 패키지에 이름이 다른 Parser가 둘 이상이면 길은 그 이름으로 시작함. atlassian의 `Cli`(`name = "atlassian"`)와 `ConfluenceCli`(`name = "confluence"`)
- 아래 enum을 품는 variant만 고르는 분기는 건너뜀(묶음)
- 시험 코드 안의 분기는 건너뜀. atlassian의 `#[cfg(test)]` 모듈에는 파싱 결과를 `match cli.command.unwrap() { Command::Wiki { command: WikiCommand::Create { .. } } => { assert… } }`로 확인하는 시험이 많고, 전에는 이것이 `atlassian wiki create` 같은 인라인 줄과 묶음 이름을 만들었음. 이름이 커맨드와 인라인 사이에 서로 다르던 까닭이 이것
- 같은 이름: 전에는 이름이 같으면 서브커맨드를 가장 많이 고르는 `match`의 것 하나만 남겼음(uv의 옵션 읽는 `match`용 규칙). 이제 그 규칙은 같은 variant를 고른 분기끼리만 쓰고, 서로 다른 variant가 같은 이름이면 모두 남겨 뒤의 것에 ` #2`를 붙이고 보고서 `adapters.commandCollisions`에 남김. 겹침이 없으면 이 항목은 보고서에 쓰지 않아 다른 저장소의 보고서는 그대로
- 핸들러를 고르는 부분(`call_stmts`와 `inline`)은 고치지 않음(13-2의 범위)

#### 2.3 고정 사례와 시험

| 파일 | 내용 |
|---|---|
| `fixtures/extract-clap/`(새로) | 표준 라이브러리만 쓰는 workspace. `clap-shim`은 `Parser`, `Subcommand`, `Args` derive와 `command`, `arg` 속성 이름만 있고 아무것도 만들지 않는 proc-macro라 `cargo check`가 됨. `tool` 패키지(라이브러리와 실행 파일 `tool`)에 커맨드 줄 둘(`tool`, `toolx`), 다른 함수에서 나누는 중첩 enum, `Box` 필드, `Args` struct가 품는 서브커맨드, `#[command(subcommand)]` 튜플 variant, 세 곳에서 flatten하는 enum, `rename_all = "snake_case"`, `#[command(name)]`, 별칭, 시험 모듈의 `match`, Parser가 품지 않는 enum(이름 겹침 하나)을 담음. 색인은 rust-analyzer 1.99.1로 만들고 경로를 지움 |
| `crates/atlas-extract/tests/clap.rs`, `clap_input.rs`(새로) | 커맨드 23개의 id, 루트 함수, 등록 위치. 묶음 다섯이 두 커맨드 줄 어디에도 커맨드로 없음. 인라인 2줄, 이름 겹침 1줄, `subcommands` 23 |
| `crates/atlas-extract/examples/clap-index.rs`(새로) | 색인과 `workspace.json`을 다시 만듦 |
| `syntax::tests::clap_holders`(새로), `subcommands_and_exports` | `holds`, `ClapType`, `rename_all`의 경우 일곱 |

#### 2.4 문서

- `docs/BUILD-GUIDE.md` 2.2: 이름 규칙 한 줄을 고치고 다섯 줄(전체 경로, 같은 enum 여러 곳, 커맨드 줄 여럿, 묶음과 시험 코드, 이름 겹침)을 더함
- `adapters.rs` 모듈 주석의 clap derive 줄, `README.md`의 고정 사례 표에 `fixtures/extract-clap/` 한 줄

### 3. atlassian 전후

입력은 `<scratch>/atl/repo`(v0.8.7, `357eb17`)와 `atlassian.scip`. 정답 목록은 디버그 실행 파일의 `--help`를 끝까지 따라간 말단(atlassian 61개, argv[0]을 `confluence`로 둔 실행 61개)과 `src/cli.rs`, `src/shell_alias.rs`의 분기를 읽고 작업 폴더에 썼다(이 저장소에는 넣지 않음).

| 항목 | 전 | 후 |
|---|---|---|
| 커맨드 전체 | 74 | 132 |
| 그중 CLI | 44 | 102 |
| CLI 인라인 줄 | 14 | 20 |
| atlassian 말단 61개 중 이름이 맞음 | 37 | 61 |
| confluence 말단 61개 중 이름이 맞음 | 0 | 61 |
| 이름과 핸들러가 모두 맞음(atlassian 61개 중) | 29 | 44 |
| 묶음이 커맨드 | 2 (`daemon`, `alias`) | 0 |
| 정답에 없는 커맨드와 인라인 줄 | 21 | 0 |
| 함수, 엣지, 어느 커맨드에서도 닿지 않는 함수 | 1,913, 4,833, 194 | 같음 |

- 계획 1장의 "이름과 핸들러가 모두 맞는 것 30개"는 계획을 쓸 때 센 값이고, 위 29는 이번에 쓴 정답 목록으로 센 값이다
- 전에 빠진 24개: `wiki` 아래 13개 중 `create`, `edit`, `comment`를 뺀 10개, `sites` 아래 7개 중 `add`를 뺀 6개, `daemon` 아래 5개, `alias` 아래 3개. `wiki view`는 `view`가 되어 최상위 `view`와 겹쳤고, 겹침은 하나만 남기는 규칙에 걸려 사라졌음. `wiki create`, `wiki edit`, `wiki comment`, `sites add`는 시험 모듈의 분기에서 나온 인라인 줄로만 이름이 맞았음
- 전에 정답에 없던 21개: 위 단계가 빠진 이름(`atlassian add`, `atlassian run`, `atlassian list` 등 16개), 묶음 둘, confluence persona의 분기가 `atlassian spaces`, `atlassian pages`로 나온 둘, 시험 모듈의 인라인 줄 `atlassian jira edit` 하나
- persona: crate의 `[[bin]]`은 `atlassian` 하나다. `Persona::detect`가 `ATLASSIAN_PERSONA`나 argv[0](`confluence`, `conf`)을 보고 `ConfluenceCli`로 파싱하며, 저장소의 `confluence`, `conf` 스크립트와 npm `bin`이 이 이름으로 띄운다. 그래서 `ConfluenceCommand` 아래는 `confluence …`로 이름을 지었다. `conf`는 같은 Parser를 다른 표시 이름으로 부르는 것이라 따로 두지 않았다. 전에는 이 쪽 분기 61개 중 둘만 `atlassian …`로 나오고 나머지는 Jira 쪽과 이름이 같아 버려졌다
- `SitesCommand`, `DaemonCommand`, `AliasCommand`는 두 커맨드 줄 아래에 다 있어 분기 하나가 `atlassian sites add`와 `confluence sites add` 둘이 된다. `JiraWorkflow`는 최상위 `Command`와 `confluence jira` 아래에, `ConfluenceWorkflow`는 `atlassian wiki`와 `confluence` 최상위 아래에 flatten됨

#### 핸들러가 정답과 다른 것 (13-2의 규칙)

이름은 모두 맞고, 다른 것은 모두 문장 여러 개인 분기다. 두 커맨드 줄이 같은 분기를 쓰므로 atlassian 17개, confluence 17개가 같은 내용이다.

| 분기 | 개수 | 지금 | 정답으로 읽은 것 |
|---|---|---|---|
| `sites` add, discover, default, enable, disable, remove | 6 | 설정 저장 함수(마지막 호출) | 인라인(설정을 직접 고치고 저장) |
| workflow parent, custom-fields, move-to-sprint | 3 | 캐시 갱신 함수 | 클라이언트 메서드(`let` 문장의 호출) |
| workflow link, log-work | 2 | 인라인 | 클라이언트 메서드(`let` 문장의 호출) |
| `wiki move` | 1 | 캐시 갱신 함수 | 클라이언트 메서드 |
| `wiki labels` | 1 | 캐시 갱신 함수 | 인라인(`if`로 두 메서드 중 하나) |
| `daemon` start, stop, status, restart | 4 | 인라인 | `daemon` 모듈의 같은 이름 함수(`let` 문장의 호출) |

`sites list`와 `alias` 아래 셋은 정답도 인라인이고 지금도 인라인이다.

### 4. 다른 저장소

| 대상 | 결과 |
|---|---|
| uv(`cb44dfa`, `w10-5/uv.scip`) | 데이터와 보고서가 전과 바이트 단위로 같음. `watch/large/uv-expected.json` 대비 90개 모두 찾음 |
| qdrant(`w11-3/qdrant.scip`) | 데이터와 보고서가 바이트 단위로 같음. `watch/large/qdrant-expected.json` 대비 224개 모두 찾음 |
| mdBook(`mdbook.scip`) | 데이터와 보고서가 바이트 단위로 같음 |
| 감시 넷(mdbook, rust-playground, tokio-console, rustypaste) | 기준 안(종료 0), 정답 56개 놓침 0. 전 실행 파일의 결과와 데이터, 보고서가 바이트 단위로 같음. 색인 39.9초, 53.0초, 31.6초, 38.3초 |

uv는 10-5부터 바깥 분기와 중첩 패턴으로 위 단계 이름을 넣고 있었고, 나무로 찾은 길도 같은 이름이 되어 데이터가 바뀌지 않았다. `watch/large/uv-expected.json`은 고치지 않았다.

### 5. 확인

- `cargo test -p atlas-extract`: 새 시험 셋(`clap_holders`, `every_subcommand_is_named_by_its_whole_path`, `groups_are_not_commands_and_a_collision_is_reported`)을 포함해 통과
- `scripts/check.sh`: PASS(10:51에 끝남. fmt, clippy, workspace 시험, 뷰어 다시 빌드한 `viewer/dist`가 같음, golden)
- 정답 파일, 화면 비교 항목, `viewer/dist`, 잠금 파일은 바뀌지 않음. 고정 사례 `extract-clap`의 `Cargo.lock`은 workspace 안 두 패키지뿐이고 외부 crate가 없음

### 6. 시험하지 못한 것과 남은 것

- 핸들러 17가지(두 커맨드 줄에서 34개)는 13-2의 규칙을 기다림. 이 묶음에서는 고르는 규칙을 바꾸지 않음
- `Option<Sub>`처럼 하위 커맨드 없이도 도는 묶음(`atlassian`만 치면 TUI)은 묶음 자체를 커맨드로 두지 않음. atlassian의 `None =>` 분기는 전처럼 커맨드가 아님
- 커맨드 줄을 고르는 이름은 `#[command(name)]`만 봄. Parser가 하나이고 이름이 실행 파일과 다른 경우는 전처럼 실행 파일 이름을 씀. argv[0]로 고르는 코드 자체를 읽지는 않음
- 타입 이름은 마지막 경로 조각으로 찾음. 같은 이름의 enum이 다른 패키지에 여럿이고 쓰는 패키지에 없으면 잇지 않음(그 enum은 전 규칙으로 이름을 지음)
- 빌더(`Command::new("x").subcommand(…)`)의 중첩 이름은 전과 같음(분기를 둘러싼 분기의 이름만)
- 웹 화면, 터미널, 데스크톱에서 atlassian의 늘어난 커맨드를 재지 않음

### 7. 이 묶음 밖에서 고친 파일

없음. 고친 파일은 `crates/atlas-extract/src/{adapters.rs, syntax.rs}`, `crates/atlas-extract/tests/{clap.rs, clap_input.rs}`(새로), `crates/atlas-extract/examples/clap-index.rs`(새로), `fixtures/extract-clap/`(새로), `docs/BUILD-GUIDE.md` 2.2, `README.md`의 고정 사례 한 줄, 이 문서.

## 13단계 13-2 여러 문장 분기의 핸들러 결과

계획: `docs/PLAN-rust-13.md`의 13-2. 작업 폴더는 worktree `wt13-2`(브랜치 `s13-2`, 시작 커밋 `954a2b8`). 측정은 2026-11-26 10:38부터 11:01까지 개발 VM(8코어)에서 했고, 다른 묶음 둘이 같은 VM에서 빌드하던 때다. 비교 기준(전)은 시작 커밋을 이 worktree에서 release로 빌드한 실행 파일이고, 실제 저장소는 모두 주어진 SCIP을 그대로 썼다.

### 1. 기준 판정

| 기준 | 결과 |
|---|---|
| 합성 고정 사례의 정답과 같음 | 맞춤. `fixtures/extract-arms`의 분기 14개가 손으로 정한 답과 모두 같음(`crates/atlas-extract/tests/arms.rs`). 시작 커밋 실행 파일은 14개 중 9개가 다름 |
| atlassian에서 틀린 11개가 맞는 핸들러이거나 이유 있는 인라인 | 맞춤. 5개는 맞는 핸들러, 6개는 인라인(아래 3장에 이유). 그 밖에 인라인이던 6개가 맞는 핸들러가 됨. 나머지 분기는 그대로 |
| uv 정답 90개 | 맞춤. 찾음 90, 놓침 0, 핸들러 다름 0, 더 찾음 0. 데이터와 보고서가 시작 커밋 실행 파일의 것과 바이트 단위로 같음 |
| qdrant 정답 224개 | 맞춤. 찾음 224, 놓침 0, 핸들러 다름 0, 더 찾음 0. 데이터와 보고서가 바이트 단위로 같음 |
| 감시 넷 그대로이거나 바뀐 것마다 이유 | mdbook, rust-playground, rustypaste는 기준과 같음. tokio-console은 `gen-config`가 인라인에서 커맨드가 되어 수치 5개가 바뀜. 코드를 읽어 맞다고 보고 정답 목록과 기준을 고침(4장). 고친 뒤 네 대상 모두 기준 안(종료 0), 진입점 놓침 0 |
| mdBook | 데이터와 보고서가 바이트 단위로 같음(`<scratch>/mdbook`, `mdbook.scip`) |
| `scripts/check.sh` | PASS(11:04에 끝남) |

### 2. 바꾼 것

#### 2.1 규칙 (`crates/atlas-extract/src/adapters.rs`의 `block_handler`, `shared_calls`)

12단계까지는 문장 여러 개인 분기에서 호출인 문장(`f(x)?;`와 마지막 식) 중 저장소 함수를 부르는 마지막 것을 골랐고, `let` 문장은 보지 않았다. 그래서 일을 맡긴 뒤 설정을 저장하거나 캐시를 갱신하는 분기는 그 뒤처리 함수가 핸들러가 됐고, `let x = f(args)?;`로 맡기고 `x`를 찍기만 하는 분기는 인라인이 됐다.

새 규칙은 문장마다 "그 문장이 부르는 이름"(부르는 함수, 메서드 사슬의 앞 호출, 인자 안의 호출. 클로저와 블록 안은 보지 않음) 중 처음 나오는 저장소 함수를 그 문장의 함수로 보고, 아래 차례로 처음 정해지는 것을 쓴다.

1. 분기의 값. 마지막 식이 저장소 함수를 부르면 그 함수(전과 같음). 마지막 식이 호출은 아니지만 안에서 저장소 함수를 부르면(`if`로 두 함수 중 하나를 부름) 인라인. 그 밖에는 마지막 식이 쓰는 이름을 묶은 `let`의 함수. 마지막 식이 함수를 부르지 않는 `let`의 이름으로 값을 만들면 인라인
2. 값을 버리는 문장(`f(x)?;`, `let _ = f(x);`)
3. `let` 문장. 분기 본문의 다른 곳(갈래, 반복, 클로저 안)에서 다른 저장소 함수를 부르지 않을 때만

- 같은 `match`의 다른 분기도 부르는 함수는 공통 단계(설정 저장, 캐시 갱신, 모든 질의가 읽는 필터)로 보고, 1의 마지막 식이 아니면 고르지 않음. 이름 목록(save, refresh 같은)은 쓰지 않음
- 한 단계에 후보가 여럿이면 패턴이 묶은 이름(`args`, `id`, 그 이름으로 만든 `let` 이름)을 받는 것이 하나일 때 그것. 없거나 여럿이면 짐작하지 않고 인라인
- 이름을 쓰는지는 식의 낱말과 서식 문자열 안의 이름(`format!("{key}: {n}")`)으로 봄. 실제 값의 흐름은 따지지 않음

이 규칙을 쓰는 곳은 clap 분기 하나뿐이다. derive의 variant 분기와 빌더의 `match m.subcommand()` 분기가 같은 코드를 지난다. 커맨드 이름을 짓는 부분(13-1의 범위)은 건드리지 않았다.

#### 2.2 문법에서 읽는 것 (`crates/atlas-extract/src/syntax.rs`)

- `Arm::call_stmts`(호출인 문장의 범위)를 `Arm::stmts`로 바꿈. 문장마다 종류(마지막 식이나 `return`, `let`과 묶는 이름, 값을 버리는 문장), 부르는 이름의 위치, 쓰는 이름
- `Arm::binds`: 패턴이 묶는 이름(`Cmd::Remove { id, json }`의 `id`, `json`). 대문자로 시작하는 이름은 상수로 보고 뺌
- 단위 시험 `nested_patterns_calls_and_uses`를 새 항목에 맞게 고침

#### 2.3 고정 사례 (`fixtures/extract-arms`)

외부 crate 없이 clap의 꼴만 흉내 냄. `#[derive(Subcommand)]`는 아무것도 만들지 않는 proc-macro(`crates/arms-derive`)로 두어 고정 사례도 `cargo build`가 됨. 색인은 `cargo run -p atlas-extract --example arms-index`(rust-analyzer 1.99.1)로 만듦. 서브커맨드는 한 단계뿐이라 13-1이 이름 짓는 방식을 바꿔도 id가 그대로다.

| 분기 | 꼴 | 정답 | 시작 커밋 |
|---|---|---|---|
| add | `config::add_site(cfg, &url)?; cfg.save()?;` | `config::add_site` | `Config::save` |
| remove | `let removed = cfg.remove_site(&id)?; cfg.save()?;` 뒤에 찍기 | `Config::remove_site` | `Config::save` |
| enable, disable | 필드를 직접 고친 뒤 공통 단계(`upsert`, `save`)만 | 인라인 | `Config::save` |
| parent | `let set = client.set_parent(..)?; refresh(..);` 값은 `format!("{set}")` | `Client::set_parent` | `client::refresh` |
| fields | `read_arg`로 인자를 준비, `let n = client.edit_fields(..)?;`, `refresh` | `Client::edit_fields` | `client::refresh` |
| labels | 값이 `if`의 두 호출 중 하나, `refresh` | 인라인 | `client::refresh` |
| start | `let pid = daemon_start(cfg)?;` 뒤에 찍기 | `client::daemon_start` | 인라인 |
| find | 마지막 식이 `if`로 두 함수 중 하나 | 인라인 | 인라인 |
| search, count | `let` 이름으로 요청 값을 만듦, 필터는 둘이 같이 읽음 | 인라인 | 인라인 |
| build | 마지막 식 `Ok(Out::Text(config::build(&s, &cache)?))` | `config::build` | `config::build` |
| sync | `client.check(&id)?; client.push(&id)?;` 둘 다 `id`를 받음 | 인라인 | `Client::push` |
| show | 식 하나 | `Client::show` | `Client::show` |

### 3. atlassian (v0.8.7, `357eb17`)

분기를 손으로 읽어 답을 먼저 정한 뒤 돌렸다. 커맨드 이름은 13-1 전이라 `--help` 경로와 데이터 id가 다르다(`sites add`가 `atlassian add`). 핸들러는 함수 이름만 적는다.

| `--help` 경로 | 손으로 정한 답 | 전 | 후 |
|---|---|---|---|
| sites add | 인라인 | `AppConfig::save` | 인라인 |
| sites discover | 인라인 | `AppConfig::save` | 인라인 |
| sites default | `AppConfig::set_default_site` | `AppConfig::save` | `AppConfig::set_default_site` |
| sites enable | 인라인 | `AppConfig::save` | 인라인 |
| sites disable | 인라인 | `AppConfig::save` | 인라인 |
| sites remove | 인라인 | `AppConfig::save` | 인라인 |
| parent | `set_issue_parent` | `refresh_cli_issue_cache` | `set_issue_parent` |
| custom-fields | `edit_issue_custom_fields` | `refresh_cli_issue_cache` | `edit_issue_custom_fields` |
| move-to-sprint | `move_issues_to_sprint` | `refresh_cli_issue_cache` | `move_issues_to_sprint` |
| wiki move | `move_page` | `refresh_cli_page_cache` | `move_page` |
| wiki labels | 인라인 | `refresh_cli_page_cache` | 인라인 |
| link | `create_issue_link` | 인라인 | `create_issue_link` |
| log-work | `log_issue_work` | 인라인 | `log_issue_work` |
| daemon start | `daemon::start` | 인라인 | `daemon::start` |
| daemon stop | `daemon::stop` | 인라인 | `daemon::stop` |
| daemon status | `daemon::status` | 인라인 | `daemon::status` |
| daemon restart | `daemon::restart` | 인라인 | `daemon::restart` |

인라인으로 둔 6개의 이유:

- sites add: 인자에서 주소와 id를 고르고, 갈래 안에서 자격 증명을 저장하고, 사이트 기록과 설정 항목을 분기 안에서 직접 만듦. 사이트 기록 저장, 설정에 더하기, 설정 저장은 다른 분기도 부르는 공통 단계. 맡기는 함수 하나가 없음
- sites discover: OAuth 로그인 갈래와 찾은 사이트마다 기록하는 반복이 분기 안에 있음
- sites enable, disable: `enabled` 필드를 직접 고치고 공통 단계(사이트 기록 저장, 설정 저장)만 부름
- sites remove: 확인 질문(갈래 안), 확인 게이트, 설정에서 빼기, 캐시 지우기를 차례로 직접 함. 값을 버리는 문장 둘(확인 게이트, 캐시 지우기)이 모두 패턴의 이름을 받아 하나로 정할 수 없음. 설정에서 빼는 `remove_effective_site`를 핸들러로 볼 수도 있으나 캐시 지우기를 놓치므로 인라인이 맞다고 봄
- wiki labels: 값이 `if`의 두 호출(라벨 빼기, 더하기) 중 하나에서 옴

나머지: 데이터의 CLI 커맨드 44개 중 위 17개를 뺀 것과 인라인 줄(`sites list`, `#[cfg(test)]` 모듈 안의 분기 5개, `alias install`과 `uninstall`, `TIMER` 하나)은 그대로다. 커맨드는 74개 그대로, 인라인 줄은 15개 그대로(6개가 빠지고 6개가 들어옴). 보고서의 수치(닿지 않는 함수 194개 등)는 모두 같다.

### 4. 다른 저장소

| 대상 | 결과 |
|---|---|
| uv | 데이터, 보고서가 시작 커밋 실행 파일의 것과 바이트 단위로 같음. 정답 90개 모두 찾음(커맨드 85, 인라인 5) |
| qdrant | 바이트 단위로 같음. 정답 224개 모두 찾음(커맨드 218, 인라인 6) |
| mdBook | 바이트 단위로 같음 |
| 감시 mdbook, rust-playground, rustypaste | 기준과 같음. 진입점 놓침 0 |
| 감시 tokio-console | 아래 |

tokio-console의 `main`에서 `Some(config::OptionalCmd::GenConfig) => { let toml = args.gen_config_file()?; println!("{}", toml); return Ok(()); }`가 전에는 인라인이었고 이제 `Config::gen_config_file`이 핸들러다. `gen_config_file`이 기본값과 인자를 합쳐 설정 파일 글을 만드는 함수이고 분기는 그 글을 찍기만 하므로 맞다고 봄(3단계 `let` 규칙, atlassian의 `daemon start`와 같은 꼴). `watch/expected/tokio-console.json`의 그 항목을 `inline`에서 `id`와 `handler`(`tokio-console/src/config.rs:447`)로 고치고 `--only tokio-console --update`로 그 대상의 기준만 다시 씀.

| 수치 | 전 | 후 | 이유 |
|---|---|---|---|
| `adapters.inlineHandlers` | 1 | 0 | `gen-config`가 인라인에서 빠짐 |
| `adapters.subcommands` | 3 | 4 | `gen-config`가 CLI 커맨드가 됨 |
| `commandGroups.CLI` | 3 | 4 | 같은 이유 |
| `commands` | 10 | 11 | 같은 이유 |
| `commandIds` | 10개 | 11개 | `tokio-console gen-config`가 더해짐 |

엣지, 함수, 닿지 않는 함수 같은 다른 수치는 그대로다. 기준의 `tool.repoAtlas`는 이번 실행 파일을 만든 커밋 `954a2b8e1e61`(이 묶음을 커밋하기 전)로 바뀜. 고친 뒤 `--reuse`로 네 대상을 다시 맞추어 모두 기준 안(종료 0)이었다. 감시는 작업 폴더 `<scratch>/w9-2/work`를 복사해 돌렸고 색인은 대상마다 28~64초였다.

### 5. 확인

- `cargo test -p atlas-extract` 통과(새 시험 `arms` 포함). 기존 고정 사례의 정답 파일은 바뀌지 않음
- `scripts/check.sh`: PASS(fmt, clippy `-D warnings`, 전체 시험, `viewer/dist` 다시 만들기, golden 비교)
- 잠금 파일: `fixtures/extract-arms/Cargo.lock`은 외부 crate 0개, 루트 146개는 모두 2026-11-11 이전 판(`lockage2.mjs`). 루트 `Cargo.lock`은 바뀌지 않음
- 화면 비교는 돌리지 않음. 뷰어와 엔진은 바꾸지 않았고 기존 고정 사례의 추출 결과가 정답 파일과 같아 화면에 넣는 데이터가 같기 때문

### 6. 남은 것

- 이름이 같은지만 보고 값의 실제 흐름은 따지지 않음. `args.x`를 쓰면 `args`를 받는 것으로 봄. 이름을 가리는 `let`(`let args = resolve(args)`)은 같은 이름으로 이어짐
- 공통 단계는 같은 `match` 안에서만 찾음. 뒤처리를 한 분기만 부르면 공통 단계로 보지 못하고, 그 분기의 후보가 여럿이 되어 인라인이 되거나 패턴 이름을 받는 쪽이 골라짐
- 두 분기가 같은 핸들러를 부르고 그 결과를 버리면(`run(x, true)?;`와 `run(x, false)?;`) 공통 단계로 보여 인라인이 됨. 지금 잰 저장소에는 이런 분기가 없었음
- atlassian `sites remove`처럼 일을 분기 안에서 차례로 하는 커맨드는 핸들러 하나로 나타낼 수 없어 인라인으로 남음
- 13-1과 같은 파일(`adapters.rs`의 clap 부분)을 고침. 바꾼 곳은 핸들러를 고르는 블록과 그 위의 `shared` 한 줄, `find` 앞에 더한 함수 둘

## 13-3 MCP 도구 어댑터 결과

계획: `docs/PLAN-rust-13.md`의 13-3. 작업 폴더는 worktree `wt13-3`(브랜치 `s13-3`, 시작 커밋 `954a2b8`). 측정은 2026-11-26 10:32부터 11:00까지 개발 VM(8코어, 메모리 31GB)에서 했다. 13-1, 13-2가 같은 VM에서 빌드하던 때라 부하(`uptime`의 1분 값)가 8.9 안팎이었다. `<scratch>`는 이 세션의 scratchpad 폴더이고, 이 묶음의 파일은 `<scratch>/w13-3`에 있다. atlassian의 도구 이름 목록과 도구별 대조는 이 저장소에 넣지 않고 `<scratch>/w13-3/atlassian-mcp-expected.json`, `atlassian-mcp-compare.json`에 둔다.

### 1. 기준 판정

| 기준 | 결과 |
|---|---|
| 합성 고정 사례의 정답과 같음 | 맞춤. `fixtures/extract-mcp`에서 MCP 커맨드 7개(직접 만든 서버 5, rmcp 꼴 2)의 이름, 핸들러, 설명, 등록 위치와 인라인 1개가 `tests/mcp.rs`의 정답과 같음. 끼워 넣은 거짓 양성 다섯 경우(검사용 `match`, `tools/call`에서 닿지 않는 `match`, 목록에만 있는 도구, 시험 코드의 서버, `#[tool]` 없는 메서드)는 커맨드가 되지 않음 |
| atlassian의 MCP 도구 목록과 맞춰 누락 0이거나 놓친 것마다 이유 | 도구 37개를 모두 `tools/call`의 분기로 찾음(등록 위치 37개 맞음). 커맨드 13개, 인라인 24개. 24개는 지금의 분기 핸들러 규칙(clap과 같은 것)이 핸들러 함수를 못 정한 것이고, 모두 `inlineHandlers`에 `MCP 도구이름 파일:줄`로 남음(3.3) |
| uv, qdrant, mdBook, 감시 넷의 데이터가 main과 바이트 단위로 같음 | 맞춤. uv, qdrant, mdBook은 `954a2b8`로 빌드한 바이너리와 같은 SCIP으로 만든 데이터와 보고서가 같음. 감시 넷은 `watch.mjs`로 새로 색인한 데이터가 앞선 main 실행(`880a5c0`, 그 뒤 커밋은 문서만 바꿈)의 데이터와 같음(4장) |
| 고정 사례 정답과 화면 비교 항목 그대로 | 맞춤. `scripts/check.sh` PASS(고정 사례 정답, `golden.mjs`). 화면 비교 다섯 페이지 모두 다른 항목 0(4.3) |
| 화면에 새 그룹이 보임 | 맞춤. atlassian 데이터로 만든 페이지의 커맨드 목록에 `MCP` 그룹(13개)이 나오고 각 커맨드에 도구 설명이 붙음. 뷰어는 그룹을 데이터에서 그대로 묶어서 코드를 바꾸지 않음 |
| 2026-11-11 이전 판, 일반 User-Agent | 새 crate 의존성 없음. 고정 사례는 표준 라이브러리와 workspace 안의 proc-macro crate만 씀. 읽은 rmcp 소스는 `~/.cargo/registry`의 rmcp 3.9.0, rmcp-macros 3.9.0(crates.io 게시 2026-11-05) |

### 2. 바꾼 것

#### 2.1 새 모듈 `crates/atlas-extract/src/mcp.rs`

도구 하나가 커맨드 하나다. id `MCP 도구이름`, 그룹과 동사 `MCP`, 라벨은 도구 이름. `adapters::find` 끝에서 `mcp::find`를 부른다.

직접 만든 JSON-RPC 서버:

- 시작점은 패턴이 메서드 문자열 `"tools/call"`인 분기다(분기를 둘러싼 함수가 그래프 함수일 때만, 시험 코드는 뺌). 문자열 `match`가 도구를 나누는 곳으로 인정되는 것은 이 분기에서 닿을 때뿐이다
- 그 분기 본문과, 거기서 부르는 저장소 함수의 본문을 3단계까지 따라간다. 차례는 코드가 도는 차례(본문 먼저, 부르는 함수는 소스 순서로 깊이 우선)
- 그 안에서 패턴에 문자열이 있는 `match`를 모은다. 도구 목록(아래)에 있는 이름을 가장 많이 고르는 `match`가 도구를 나누는 곳이고, 목록이 없으면 이름이 가장 많은 것. 같으면 나중에 도는 것. atlassian은 `tools/call` 분기에서 인자 검사 함수와 실행 함수가 둘 다 37개 이름으로 나누는데, 검사가 먼저 돌고 실행이 뒤라서 실행 쪽을 고른다. 고정 사례의 `check_args`가 같은 경우
- 그 `match`의 분기마다 패턴의 문자열 리터럴이 도구 이름이다(`"a" | "b" =>`는 둘). 등록 위치는 분기 줄, 핸들러는 clap 분기와 같은 함수 `adapters::arm_handler`. 핸들러가 없으면 커맨드를 만들지 않고 `inlineHandlers`에 남김(clap과 같은 정책)

설명:

- `"tools/list"` 분기에서 같은 방법으로 닿는 코드의 문자열 리터럴에서 읽는다. `"name": "x"`(구조체 필드 `name: "x"`도) 뒤에서 같은 객체의 같은 깊이에 처음 나오는 `"description": "…"`. 깊이는 사이 코드의 `{`와 `}`로 재고 문자열 안의 괄호는 세지 않는다. 그래서 입력 스키마의 속성 설명은 도구 설명이 되지 않고, 스키마 뒤에 적은 도구 설명은 읽힌다
- 첫 두 인자가 문자열 리터럴인 호출 `f("x", "…", …)`도 이름과 설명. `vec![…]` 안의 호출은 문법 트리에 호출로 남지 않아서 소스 글자로 본다(리터럴 바로 앞이 `이름(`이고 두 리터럴 사이가 쉼표뿐)
- 첫 문장만 쓴다(`source::first_sentence`). 리터럴이 아니면(`format!(…)`) 핸들러의 문서 주석 첫 문장

rmcp:

- `#[tool_router]`가 붙은 impl 안에서 `#[tool]`이나 `#[tool(…)]`이 붙은 메서드. 속성은 경로의 마지막 이름으로 본다(`rmcp::tool`도). 파일 글자에 `tool_router`가 있는 파일만 syn으로 다시 읽는다
- 이름은 `name = "…"`, 없으면 메서드 이름. 설명은 `description = "…"`, 없으면 문서 주석. rmcp-macros 3.9.0의 `tool.rs`가 하는 대로다
- 핸들러는 그 메서드(그래프 함수가 아니면 뺌), 등록 위치는 `#[tool]` 줄

같은 도구 이름이 둘 나오면 먼저 찾은 것만 쓴다(직접 만든 서버 먼저).

#### 2.2 `adapters.rs`

- clap 분기의 핸들러 고르기 코드를 함수 `arm_handler(ctx, doc, arm) -> Option<usize>`로 옮겼다. 규칙은 그대로이고 clap과 MCP가 함께 부른다. 13-2가 이 규칙을 바꾸므로 합칠 때 13-2의 규칙을 이 함수 안에서 부르면 MCP도 따라간다
- `AdapterReport`에 `mcpTools`(만든 MCP 커맨드 수). 0이면 보고서 JSON에 쓰지 않아 다른 저장소의 보고서는 바이트 단위로 그대로다
- 모듈 머리의 어댑터 표에 MCP 줄

#### 2.3 고정 사례 `fixtures/extract-mcp`

표준 라이브러리만 쓰는 workspace. `mcp-demo`(실행 파일)와 `mcp-macros`(proc-macro). `mcp-macros`의 `tool_router`, `tool`은 rmcp와 이름만 같고 항목을 그대로 돌려준다. 이렇게 해서 rmcp 없이 `cargo check --all-targets`가 경고 없이 통과한다. `serde_json::json!` 대신 토큰을 글자로 바꾸는 `json!` 매크로를 직접 둔다(어댑터는 문법과 SCIP만 읽음).

| 경우 | 정답 |
|---|---|
| 한 줄 분기 `"list_items" => tools::list_items()` | 핸들러 `tools::list_items`, 설명은 목록의 첫 문장 |
| 스키마 뒤에 적은 설명, 스키마 안 속성의 `description` | 도구 설명만 읽음 |
| or 패턴 `"add_item" \| "rename_item"` | 커맨드 둘, 핸들러 하나, 설명은 `tool("x", "…", …)` 호출에서 각각 |
| `let` 다음 호출인 마지막 식 | clap 규칙대로 `tools::remove_item`. 설명이 변수라서 문서 주석 |
| `let`과 `format!`뿐인 분기 | 인라인 `MCP sync_all …` |
| 같은 이름으로 먼저 나누는 `check_args` | 도구를 나누는 곳이 아님 |
| `tools/call`에서 닿지 않는 `route`의 `"list_items"` | 보지 않음 |
| 목록에만 있는 `listed_only`, 시험 코드의 `"tools/call"` 분기 | 커맨드 없음 |
| rmcp 꼴 `#[tool(description = …)]`, `#[tool(name = …)]`와 문서 주석, `#[tool]` 없는 메서드 | 커맨드 둘(`increment`, `get_value`), `reset`은 없음 |

색인은 `cargo run -p atlas-extract --example mcp-index`(rust-analyzer 1.99.1)로 만들었다. 함수 16, 엣지 call 15, `index.scip` 21,772 B.

#### 2.4 문서

- `docs/BUILD-GUIDE.md` 2.2: 표에 MCP 서버 줄, 규칙 절
- README: 자동으로 찾는 프레임워크 줄에 MCP 서버, 파일 표에 `fixtures/extract-mcp/`

### 3. atlassian

#### 3.1 정답 목록 만들기

디버그 빌드 `target/debug/atlassian mcp`를 HOME과 XDG_CONFIG_HOME을 빈 폴더로 두고 stdio로 돌려 `initialize`, `notifications/initialized`, `tools/list`를 보냈다. 로그인 없이 응답했고(`site=unconfigured`) 도구 37개가 왔다. 계획의 "약 90개"는 소스의 문자열 분기를 센 어림이었다. 같은 이름으로 나누는 `match`가 서버 코드에 셋(인자 검사, 캐시를 읽는지 판단, 실행)이 있고 도구 수는 37이다.

#### 3.2 전과 후

같은 SCIP(`<scratch>/atl/atlassian.scip`)으로 `954a2b8` 바이너리와 이 묶음의 바이너리를 돌렸다.

| 항목 | 전 | 후 |
|---|---|---|
| `tools/list`의 도구 | 37 | 37 |
| 도구를 나누는 분기로 찾음 | 0 | 37 (등록 위치 모두 맞음) |
| MCP 커맨드 | 0 | 13 |
| 인라인(`MCP 도구이름 파일:줄`) | 0 | 24 |
| 커맨드 전체 | 74 | 87 |
| `inlineHandlers` | 15 | 39 |
| 도구 설명을 리터럴에서 읽음 | 없음 | 37 중 34 (셋은 `format!`이라 핸들러 문서 주석) |
| MCP 밖의 데이터(함수, 엣지, 다른 커맨드) | | 같음 |

설명을 읽은 34개는 모두 `tools/list`가 돌려준 설명의 첫 문장과 같다. 34개 중 `json!` 객체에서 읽은 것이 25개, `workflow_tool(이름, 설명, …)` 호출에서 읽은 것이 9개다.

#### 3.3 놓친 것과 이유

커맨드가 되지 않은 24개는 분기 본문이 여러 문장이고, 지금 규칙이 보는 호출 문장(`f(x)?;` 꼴과 마지막 식)에 저장소 함수가 없다. 마지막 식이 `Ok(json!({…}))`(22개)나 `Ok(payload)`(2개)처럼 값을 만드는 식이고 저장소 함수 호출은 `let` 문장 안에 있다. 함수로 빼거나 13-2의 규칙(마지막 식이 쓰는 `let`의 호출)으로 잡힐 꼴이다.

커맨드 13개의 핸들러를 보면, 도구 이름과 맞는 클라이언트 함수를 고른 것이 2개(삭제 도구 둘)이고 11개는 분기의 뒤처리를 골랐다. 10개는 캐시를 다시 채우는 함수(`refresh_mcp_issue_cache`, `refresh_mcp_page_cache`), 1개는 받은 사용자를 캐시에 넣는 함수다. 계획 1장의 "여러 문장으로 된 분기에서 마지막 호출을 핸들러로 고름"과 같은 문제이고 13-2가 고치는 규칙이다. 이 묶음은 그 규칙을 그대로 부른다.

### 4. 다른 저장소

#### 4.1 큰 저장소 셋

`954a2b8`을 `git archive`로 풀어 따로 빌드한 바이너리(전)와 이 묶음의 바이너리(후)를 같은 SCIP으로 돌렸다.

| 대상 | SCIP | 데이터 | 보고서 | 진입점 대조 |
|---|---|---|---|---|
| uv | `<scratch>/w10-5/uv.scip` | 같음 | 같음 | 정답 90 중 찾음 90 |
| qdrant | `<scratch>/w11-3/qdrant.scip` | 같음 | 같음 | 정답 224 중 찾음 224 |
| mdBook | `<scratch>/mdbook.scip` | 같음 | 같음 | |

#### 4.2 감시 넷

`<scratch>/w9-2/work/repos`를 `<scratch>/w13-3/work`로 복사해 `node scripts/watch.mjs --work <scratch>/w13-3/work --bin target/release/repo-atlas`로 돌렸다. 결과는 기준 안(종료 0). 색인 시간은 mdbook 60.9초, rust-playground 77.8초, tokio-console 50.3초, rustypaste 45.6초. 네 대상의 데이터는 앞선 main 실행 결과(`<scratch>/w9-2/work/out`, 저장소 `880a5c0`)와 바이트 단위로 같다. `880a5c0`과 `954a2b8` 사이는 문서만 바뀌었다(`git diff --stat`). 감시 기준(`watch/baseline.json`)은 바꾸지 않았다.

#### 4.3 화면 비교

`target/release/repo-atlas pack`으로 다섯 고정 사례 페이지를 만들어 `screencmp.mjs run`으로 재고 `base11-*.json`과 견줬다.

| 페이지 | 항목 | 다른 항목 |
|---|---|---|
| strata | 234 | 0 |
| synth-small | 230 | 0 |
| extract-mini | 171 | 0 |
| extract-svc | 220 | 0 |
| statechart-strata | 205 | 0 |

### 5. 확인한 방법

- `cargo test -p atlas-extract --test mcp`, `mcp.rs`의 단위 시험(키 읽기, 리터럴 끝, 객체 깊이, 앞 줄 찾기)
- `bash scripts/check.sh` PASS
- `python3 ~/.claude/skills/stop-slop-ko/scripts/slop_scan.py docs/result-13/13-3.md(지금은 이 문서에 합침) docs/BUILD-GUIDE.md README.md --info`: WARN 0

### 6. 남은 것

- 13-2와 합칠 때 `arm_handler`가 13-2의 규칙을 부르게 한다. 합친 뒤 atlassian의 MCP 커맨드 수와 핸들러를 다시 잰다(지금 13 커맨드, 24 인라인)
- rmcp는 고정 사례의 흉내로만 확인했다. rmcp를 쓰는 실제 저장소(레지스트리에 obsidian-mcp 5.1.1이 있음)를 색인해 보지 않았다. `ToolRouter::new().with_route(…)`로 손으로 만든 라우터, `#[tool(description = concat!(…))]`처럼 리터럴이 아닌 설명도 아직 보지 않음
- 메서드를 `#[serde(tag = "method")]` enum으로 나누는 서버, 도구 이름을 `HashMap`에 넣어 찾는 서버, 도구 객체의 `"description"`이 `"name"`보다 앞에 오는 목록은 못 읽음
- 목록에만 있고 나누는 분기가 없는 도구는 보고서에 남기지 않는다
