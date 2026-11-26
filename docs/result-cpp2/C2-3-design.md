# C/C++ C2단계 C2-3 설계: CLI

계획: `docs/PLAN-cpp.md`의 C2-3(`getopt`/`getopt_long`, argv 문자열 비교 사슬, `{"이름", 함수}` 커맨드 표, CLI11, cxxopts). 작업 폴더는 worktree `c2-3`(브랜치 `sC2-3`, 시작 커밋 `d694123`). 이 문서는 단계 A의 설계다. C1-1의 `crates/atlas-cpp`가 아직 main에 없어서 추출 코드는 쓰지 않았고, 고정 사례와 손으로 쓴 정답, 공개 저장소 정답, 대조 스크립트의 CLI 대조를 만들었다. 측정은 2026-11-26 14:40부터 14:50까지(UTC) 개발 VM(8코어, 메모리 31GB)에서 했고 다른 묶음이 같은 VM에서 일하던 때다(부하 평균 1분 값 5.3~5.7).

## 1. 데이터에 넣는 것

Rust의 clap 커맨드(`crates/atlas-extract/src/adapters.rs`, `clap_builder.rs`)와 같은 모양으로 만든다. 데이터 형식은 `repo-atlas/1` 그대로이고 새 필드가 없다.

| 필드 | 값 | Rust에서 같은 것 |
|---|---|---|
| `group`, `verb` | `CLI`, `CLI` | clap 서브커맨드 |
| `id`, `label` | 경로. 실행 파일 이름부터 낱말을 모두 이은 것(`optc remote add`, `ninja -t browse`). 겹치면 뒤의 것에 ` #2`, 보고서 `commandCollisions` | `words.join(" ")` |
| `root` | 분기나 표 항목이 일을 맡기는 함수의 id | `block_handler`가 고른 함수 |
| `reg` | 고르는 자리 `파일:줄`. 비교 사슬은 그 `if` 줄, 표는 항목 줄, CLI11은 `callback` 줄이나 `parse` 뒤의 `if` 줄 | 분기(arm) 줄 |
| `desc` | 표의 설명 글자(ninja `kTools`, optc `kTools`), CLI11 `add_subcommand`의 둘째 인자. 없으면 핸들러의 문서 주석 요약 | `.about("…")`, 문서 주석 |

- 핸들러 함수가 없는 분기(그 자리 코드만 있음)는 커맨드를 만들지 않고 보고서 `inlineHandlers`에 `경로 파일:줄`로 남긴다(`optc version src/optc/main.c:141`). 보고서 `subcommands`는 만든 CLI 커맨드 수. 키 이름은 Rust와 같다
- 실행 파일 이름은 그 분기가 있는 파일의 CMake 타깃 이름(실행 파일). 맨 위 커맨드에 이름 글자가 있으면 그것(CLI11 `App{설명, "이름"}`, cxxopts `Options("이름", …)`). Rust가 `Command::new("x")`의 글자를 쓰는 것과 같다. `argv[0]`의 끝 이름으로 고르는 커맨드 줄(busybox 꼴)은 그 이름이 맨 앞(`mhello`). Rust에서 `argv[0]`로 고르는 둘째 커맨드 줄(`confluence`)이 그 이름으로 시작하는 것과 같다
- 엣지는 더하지 않는다. 분기 안의 호출은 C1의 `call`이고, 표를 도는 함수 포인터 호출과 `callback(함수)`의 함수 값 넘김은 C2-1(간접 엣지)의 몫이다. 고정 사례 정답에는 그 엣지를 적어 두었다(표 포인터 호출 `dyn`, `via`는 표 이름, 함수 값 넘김 `call`). 종류는 C2-1이 정하면 고친다
- 실행 파일 커맨드(C1, `main`마다 하나)는 그대로 둔다. Rust도 `bin:` 커맨드와 clap 커맨드가 함께 있다

## 2. 커맨드가 되는 것과 아닌 것

Rust는 clap 서브커맨드만 커맨드로 보이고 플래그는 보이지 않는다. C/C++에서도 이 규칙을 지킨다. 다만 C/C++에는 정의(enum, `Command::new`)가 없는 손으로 쓴 분기가 많아서, 무엇이 서브커맨드 낱말인지를 아래 규칙으로 정한다.

1. 낱말 자리. 아래에서 온 문자열을 낱말로 본다
   - `main`의 둘째 매개변수 `argv`의 원소: `argv[1]`처럼 정수 상수 첨자, `argv[optind]`(getopt 뒤의 첫 낱말). 그것으로 초기화한 지역 변수(`const char *word = argv[optind]`, `std::string cmd = argv[1]`, `std::string_view word{argv[1]}`)
   - `argv[0]`의 끝 이름: `argv[0]`을 인자로 받은 호출의 결과를 담은 지역 변수(`cli_base_name(argv[0])`, `basename(argv[0])`, `strrchr(argv[0], '/')`). 이 낱말로 고른 커맨드의 경로는 그 이름으로 시작함
   - 함수의 매개변수. 그 함수를 부르는 곳이 낱말을 인자로 넘기거나(`find_applet(argv[1])`), 커맨드 분기나 표 항목 안에서 부를 때(`dispatch(argv[2], …)`가 `mini table` 분기 안에). 뒤의 경우는 그 분기의 아래 단계(6번)
   - cxxopts `parse_positional({"command", …})`에 적은 위치 인자 이름의 값(`result["command"].as<std::string>()`)
2. 견주는 법. 낱말 전체가 글자와 같은지 보는 것만: `strcmp`와 `strcasecmp`의 `== 0`과 `!`, `std::string`과 `std::string_view`의 `==`, `compare("x") == 0`. 앞부분만 보는 것(`strncmp(w, "x-", 2)`, `substr(0, 4) == "git-"`, `rfind(…, 0)`)과 저장소 함수로 견주는 것(lz4 `exeNameMatch`)은 아님
3. `-`로 시작하는 글자(`"-h"`, `"--help"`)는 옵션이라 커맨드가 아님
4. 옵션은 커맨드가 아님: getopt의 `case`, cxxopts의 `result.count("x")`, CLI11의 `add_option`, `add_flag`. 함수를 부르고 끝나는 옵션(`case 'V': return print_version();`)도 아님. Rust에서 clap의 `--version`, `--help`가 커맨드가 아닌 것과 같다. 하나만 예외로 둔다. 옵션 값이 이름 표(`{"이름", 함수}`)에서 함수를 고르면 그 표의 항목마다 커맨드이고, 경로는 실행 파일 이름, 옵션 글자, 항목 이름(`ninja -t browse`, `optc -t stats`). 짧은 글자가 없는 옵션이면 `--긴이름`. ninja의 `-t`처럼 표의 함수가 프로그램의 일을 대신하는 서브 도구라서다. 옵션 값을 글자 사슬로 견주는 것(ninja `-d`, `-w`, optc `--color`)은 설정을 바꿀 뿐이라 커맨드가 아님
5. 분기의 결과. 낱말을 견주는 `if` 갈래마다
   - 본문에서 Rust의 핸들러 규칙(BUILD-GUIDE 2.2의 분기 핸들러, `block_handler`)으로 저장소 함수를 고르면 커맨드
   - 고를 함수가 없고 갈래가 `return`이나 `exit`로 끝나면 인라인
   - 갈래가 끝나지 않고 이어 가면, 사슬(그 `if`와 `else if`들) 뒤의 코드가 저장소 함수를 부르지 않을 때만 커맨드(leveldb `ok = HandleDumpCommand(…);` 뒤 `return ok ? 0 : 1;`, cxtool `rc = cx::build(…);` 뒤 `return rc;`). 부르면 설정하는 갈래라 아무것도 만들지 않음(mbox의 `mquiet`이 `cli_set_quiet()` 뒤 `find_applet`으로 이어 감, ninja `-t targets depth`)
6. 아래 단계와 묶음. 커맨드의 루트 함수나 분기가 부르는 함수 안에서 그 함수의 매개변수에서 온 낱말을 다시 견주면 아래 단계 커맨드이고 경로가 이어진다(`optc remote add`). 함수 안의 비교는 서로 다른 글자 둘 이상과 견주는 사슬이거나 이름 표일 때만 본다. 핸들러가 사용자가 준 값을 한 번 견주는 것(`if (args[1] == "origin")`)을 서브커맨드로 보지 않으려는 것이다. `main`에서 `argv[1]`을 견주는 것은 글자 하나여도 됨(leveldb `dump`). 아래 단계가 있는 위 단계는 묶음이라 커맨드가 아님(Rust `uv pip`). 다만 사슬이 낱말 수 검사(`if (argc >= 1)`, `if (!args.empty())`) 안이라 낱말 없이 부르면 함수가 제 일을 계속하는 경우는 위 단계도 커맨드로 남긴다(ninja `-t targets`, cpptool `log`). Rust는 `rustup show`처럼 혼자 도는 묶음도 커맨드로 보지 않지만, ninja의 `-t targets`는 낱말 없이 쓰는 것이 기본이라 빼면 `ToolTargets`에서 닿는 함수가 어느 커맨드에도 들지 않는다
7. 같은 표나 사슬을 여러 길로 찾으면 길마다 커맨드 하나이고 핸들러와 등록 위치는 같다(mbox의 `mhello`와 `mbox mhello`). Rust에서 enum 하나가 여러 부모 아래 있을 때와 같다. 길은 64개까지(`CLAP_PATHS_MAX`)
8. 시험 코드(C2-2가 시험 함수로 보는 함수)와 그 안에서만 부르는 함수의 비교는 보지 않는다. Rust가 시험 안의 `match`를 보지 않는 것과 같다

## 3. 항목별로 찾는 법

모두 libclang 커서에서 읽는다. scip-clang 색인에는 정의, 참조, 관계만 있고 식의 모양(`if` 조건, 비교의 두 쪽, 람다 본문, 초기화 목록)이 없어서 CLI를 찾는 데는 쓰지 않는다. 저장소 밖 함수(`strcmp`, `getopt_long`, `CLI::App::add_subcommand`)는 정의가 없어도 선언의 한정 이름과 USR로 알아볼 수 있다.

### 3.1 getopt와 getopt_long

- 고리: 이름이 `getopt`, `getopt_long`, `getopt_long_only`이고 선언이 저장소 밖인 `CallExpr`. 그 결과를 받은 변수(`c = getopt_long(…)`)를 조건으로 하는 `SwitchStmt`가 같은 `WhileStmt`나 `ForStmt` 본문 안에 있으면 옵션 고리
- `CaseStmt`의 값: 글자 상수(`'t'`)면 짧은 옵션. 정수나 enum 상수(`OPT_COLOR = 256`)면 4번째 인자 `struct option` 표(`DeclRefExpr`가 가리키는 `VarDecl`의 `InitListExpr`, 원소 `{"이름", 인자, 깃발, 값}`)에서 값이 같은 원소의 이름으로 `--color`. 표 자체는 함수가 없으므로 커맨드를 만들지 않음
- 옵션 값: `case` 본문에서 `optarg`(저장소 밖 전역 `DeclRefExpr`)를 인자로 넘긴 저장소 함수의 그 매개변수가 옵션 값 자리(`optc_find_tool(optarg)`, ninja `ChooseTool(optarg)`). 그 함수 안의 이름 표만 커맨드가 됨(2장 4번)
- `getopt` 뒤의 첫 낱말은 `argv[optind]`. getopt 문자열의 앞 `+`는 보지 않음
- 데이터: 옵션 고리는 커맨드도 엣지도 더하지 않음. `case` 본문의 호출은 C1 `call`

### 3.2 argv 문자열 비교 사슬

- `main` 찾기: 이름이 `main`이고 외부 연결인 `FunctionDecl`. 둘째 매개변수(`char **`, `const char **`, `char *[]`)가 argv
- 낱말: 2장 1번. `ArraySubscriptExpr`의 밑이 argv `ParmDecl`을 가리키는 `DeclRefExpr`이고 첨자가 `IntegerLiteral`이거나 `optind`. 지역 변수는 `VarDecl`의 초기값이 그런 식인 것(암시적 변환과 `CXXConstructExpr`를 벗김)
- 비교: C는 `strcmp`, `strcasecmp`의 `CallExpr`. 인자 하나가 낱말, 하나가 `StringLiteral`이고 부모가 `BinaryOperator`(`== 0`)이거나 `UnaryOperator`(`!`). C++는 `operator==`(`std::basic_string`, `std::basic_string_view`)인 `CallExpr`(libclang 18은 `CXXOperatorCallExpr`를 이름 `operator==`인 `CallExpr`로 보임. 글자 쪽은 `UnexposedExpr` 아래의 `StringLiteral`)과 `compare` 메서드 호출 뒤의 `== 0`
- 사슬: 같은 낱말 변수를 견주는 `IfStmt`가 `else if`로 이어지거나 같은 블록에 차례로 놓인 것. 조건이 `&&`로 다른 조건과 묶여도 됨(`strcmp(argv[1], "table") == 0 && argc > 2`). `||`로 묶인 글자는 갈래마다 같은 핸들러
- 분기 본문: Rust의 핸들러 규칙(2장 5번)에 C1-1의 "범위 안 저장소 함수 호출" 목록을 씀
- `argv[0]` 끝 이름: 2장 1번. 경로는 그 글자로 시작

### 3.3 `{"이름", 함수}` 표

- 표: 배열 `VarDecl`(전역, 함수 안 `static`, 클래스 `static` 멤버)의 `InitListExpr`에서 원소가 `InitListExpr`이고 그 안에 `StringLiteral` 하나 이상과 함수 참조 하나 이상이 있는 것. 함수 참조는 `FunctionDecl`을 가리키는 `DeclRefExpr`, 멤버 함수 포인터는 `&Class::Method`(`UnaryOperator` 아래 `CXXMethod` 참조). 이름 다음 `const char *` 필드의 `StringLiteral`은 설명(`desc`). 이름이 `NULL`인 끝 원소는 뺌. `#ifdef`로 빠진 원소는 libclang이 보지 않음(ninja의 `_WIN32` 둘)
- 찾는 고리: `for`, `while`, 범위 `for`가 표를 돌고(표 `DeclRefExpr`나 표를 가리키는 포인터 `t = kTools`) 본문에서 원소의 문자열 필드(`MemberRefExpr`)를 2장 2번의 방법으로 낱말과 견줌. 그 함수가 원소를 돌려주든(`return t;`, ninja `ChooseTool`) 바로 부르든(`return (this->*e.run)(args);`) 같음
- 낱말 자리: 견주는 다른 쪽이 그 함수의 매개변수면 부르는 곳을 봄(2장 1번). `argv[1]`이면 실행 파일 이름 다음, `argv[0]` 끝 이름이면 이름만, `case 't'`의 `optarg`면 `-t` 다음, 커맨드 분기 안이면 그 경로 다음
- 커맨드: 원소마다 하나. `root`는 원소의 함수, `reg`는 원소의 줄. 표의 함수가 다시 사슬이나 표로 나누면 2장 6번
- 아닌 것: 낱말과 견주지 않고 모두 도는 표(mbox `kHooks`), 함수 필드가 없는 표(`struct option`), 환경 변수 같은 낱말 아닌 글자로 찾는 표
- 엣지: 원소의 함수를 부르는 포인터 호출은 C2-1. CLI 쪽은 표 `VarDecl`과 (이름, 함수) 목록을 C2-1과 나눠 쓸 수 있음(4장)
- 못 다루는 것: `std::map<std::string, 함수>`와 `unordered_map` 표를 `find`로 찾는 꼴, 매크로로 만드는 표(X-macro)

### 3.4 CLI11

- 알아보기: 받는 쪽 타입이 `CLI::App`인 메서드 호출(`CallExpr`의 대상 `CXXMethod`의 한정 이름 `CLI::App::add_subcommand`, `callback`, `parsed`, `got_subcommand`, `operator bool`). 맨 위 커맨드는 타입이 `CLI::App`인 `VarDecl`. 생성 인자의 둘째 `StringLiteral`이 이름
- 정의 나무: `add_subcommand("이름", "설명")` 호출마다 정의 하나. 부모는 받는 쪽 식이 가리키는 정의(App 변수, 앞서 결과를 담은 `CLI::App *` 변수, 바로 앞의 `add_subcommand` 사슬). Rust의 `clap_builder`처럼 정의와 고르는 자리를 따로 읽고 정의 노드로 맞춤
- 고르는 자리
  - `callback(인자)`: 받는 쪽이 정의 노드. 인자가 람다(`LambdaExpr`)면 람다 본문을 분기 본문처럼 보고 핸들러 규칙으로 고름(람다 안의 호출은 C1에서 감싼 함수의 엣지). 인자가 함수 참조면 그 함수. 고를 함수가 없으면 인라인(`c11tool version`). `reg`는 `callback` 줄
  - `parse` 뒤의 `IfStmt` 조건이 `*sub`(`operator bool`), `sub->parsed()`, `app.got_subcommand("이름")`이면 그 정의 노드(이름 글자는 부모의 자식 이름으로 찾음). 본문은 핸들러 규칙. `reg`는 `if` 줄
- 자식이 있는 정의는 묶음(`c11tool remote`). 고르는 자리가 없는 정의는 아무것도 만들지 않음(`c11tool debug`. Rust에서 분기가 없는 variant와 같음)
- 옵션: `add_option`, `add_flag`는 무시
- `CLI11_PARSE` 매크로 본문은 저장소 밖 함수만 부름

### 3.5 cxxopts

- 알아보기: 타입 `cxxopts::Options`의 `VarDecl`(생성 인자 첫 `StringLiteral`이 이름), `add_options()` 뒤 `operator()` 사슬(첫 인자 `"짧은,긴"`), `parse_positional`의 초기화 목록 글자(위치 인자 이름), `parse`의 결과를 담은 `cxxopts::ParseResult` 변수
- 낱말: 결과 변수의 `operator[]("이름")` 뒤 `as<std::string>()`이고 이름이 위치 인자인 식, 또는 그것으로 초기화한 지역 변수. 비교 사슬은 3.2와 같음
- 아닌 것: `result.count("이름")`을 조건으로 하는 분기(플래그), 위치 인자가 아닌 옵션 값의 비교(`result["format"].as<std::string>() == "json"`)
- cxxopts에는 서브커맨드가 없어서 커맨드는 위치 인자 낱말로만 생김

## 4. C1-1에서 필요한 것

C2-3은 함수 본문의 식 모양을 봐야 하므로 C1-1이 번역 단위를 파싱하며 걷는 커서를 같이 쓰는 것이 가장 싸다. 아래를 기대한다. 이름은 예시이고 C1-1의 모양에 맞춘다.

| 필요한 것 | 쓰는 곳 |
|---|---|
| 번역 단위마다 파싱한 `clang::TranslationUnit`(또는 최상위 `Entity`)을 받아 걷는 자리. 예: `trait TuPass { fn visit(&mut self, tu: &Entity, file: &Path, ctx: &CppCtx); }`를 C1-1이 TU마다 부름. 같은 파일이 여러 번(lz4) 나오면 한 번만 | 비교 사슬, 표, CLI11, cxxopts를 찾음 |
| 함수 찾기: `ctx.function_of(&Entity) -> Option<FnId>`(정의 커서에서), `ctx.function_at(file, line) -> Option<FnId>`. USR만으로 찾으면 안 됨. C 실행 파일 둘의 `main`은 USR이 `c:@F@main`으로 같고 C++ 셋은 `c:@F@main#I#**C#`로 같으며, `src/optc/main.c`와 `src/mbox/main.c`의 static `usage`는 USR `c:main.c@F@usage`가 같음(고정 사례에서 확인). (USR, 정의 파일) 쌍이나 정의 위치로 찾아야 함 | 핸들러, 표 항목의 함수, `main` |
| 호출 대상: `ctx.callee(&Entity /*CallExpr*/) -> Option<FnId>`. 저장소 밖이면 `None`과 한정 이름(`strcmp`, `CLI::App::callback`) | 비교 함수와 라이브러리 메서드 알아보기 |
| 범위 안 호출: `ctx.calls_in(file, range) -> Vec<(Pos, FnId)>`. 람다 안 호출 포함 여부를 고를 수 있게(Rust `functions_in`은 클로저 안을 보지 않음). 매크로 본문 호출 표시 | Rust 핸들러 규칙(`block_handler`) |
| 파일의 타깃: `ctx.target_of(file) -> Option<(타깃 이름, 종류)>`. 실행 파일인지 | 경로의 첫 낱말 |
| 함수의 시험 여부: `ctx.is_test(FnId)`(C2-2와 함께) | 시험 안 비교 빼기 |
| 문서 주석 요약: `ctx.summary(FnId)` | `desc`가 없을 때 |
| 커맨드 넣기와 보고서: `out.commands.push(Command{…})`, 보고서의 `inline_handlers`, `subcommands`, `command_collisions`(Rust의 `f.report`와 같은 키) | 결과 |
| C1-1 실행 파일 커맨드의 `id`(`bin:<타깃>`)와 겹치지 않는 id | 커맨드 id |

C2-1과는 표 하나(`VarDecl`, 원소의 이름과 함수, 원소 줄)를 같이 찾는다. 한쪽이 표 목록을 만들고 다른 쪽이 쓰는 것이 좋다. 합칠 때 정할 일이다.

## 5. 고정 사례와 정답

`fixtures/cpp-cli/`: 파일 21개(정답 제외, 1,160줄. shim 제외 702줄). C 정적 라이브러리 `cli_util`과 실행 파일 다섯(`optc`, `mbox`는 C, `cpptool`, `c11tool`, `cxtool`은 C++17). CLI11과 cxxopts는 `shim/`에 이름과 모양만 흉내 내어 새로 쓴 것이고 남의 코드를 넣지 않았다. shim은 `ExternalProject`로 따로 빌드해 `compile_commands.json`(항목 10)에 들지 않고, 헤더에는 선언만 있다. 그래서 shim 함수는 저장소 함수가 아니고, 저장소 밖에 설치된 라이브러리처럼 보인다. 헤더 전용인 진짜 CLI11을 저장소에 넣어 둔 경우는 다루지 않는다(7장).

| 항목 | 양성 | 음성 |
|---|---|---|
| getopt, getopt_long | `optc -t stats`, `optc -t dump`(옵션 값이 이름 표를 찾음) | `-V`가 함수를 부르고 끝남, `--color` 값의 strcmp 사슬, `struct option` 표, rm 안의 `getopt` `-f` |
| argv 비교 사슬 | `optc add`, `optc rm`, `optc remote add`, `optc remote show`, `cpptool init`, `status`, `log`, `log short`, `log long`, `gc`, `cxtool build`, `clean`, 인라인 `optc version` | `strncmp` 앞부분, `substr` 앞부분, `"-h"`와 `"--help"`, 환경 변수 비교 둘, 핸들러 안의 한 번 비교(`origin`), 묶음 `optc remote`, `cpptool remote` |
| `argv[0]` 끝 이름 | `mhello`, `mcount`, `mver` | 설정만 하고 이어 가는 `mquiet` |
| `{"이름", 함수}` 표 | `mbox mhello`, `mbox mcount`, `cpptool remote add`, `cpptool remote list`(멤버 함수 포인터) | 차례로 모두 부르는 `kHooks` |
| CLI11 | `c11tool add`(람다), `remote add`(함수 값), `list`(`*sub`), `remote rm`(`parsed()`), `gc`(`got_subcommand`), 인라인 `c11tool version` | 묶음 `c11tool remote`, 고르는 자리가 없는 `debug`, 플래그 |
| cxxopts | `cxtool build`, `cxtool clean`(위치 인자 값, 이어 가는 갈래) | `result.count("list")`, 옵션 `--format` 값 비교 |

정답 `fixtures/cpp-cli/expected.json`(`complete: true`): 함수 49(C1), 엣지 74(C1 call 65, C2 dyn 8, C2 call 1), 커맨드 33(C1 main 5, C2 CLI 26, C2 인라인 2), `notCommands` 20, `notFunctions` 3, `notEdges` 3. C1 함수와 호출은 손으로 쓴 뒤 `cxxscan`과 견줬다(6장).

## 6. 공개 저장소에서 정한 것

| 대상 | C1-2가 쓴 것 | 바꾼 것 |
|---|---|---|
| ninja | `-t` 도구 17개 | 17개에 `kTools`의 설명 글자를 `desc`로 더함(`urtle`은 설명이 `NULL`이라 없음). `ToolTargets` 안의 사슬(`rule`, `depth`, `all`)로 `ninja -t targets all`(루트 `ToolTargetsList(State *)`)과 인라인 `ninja -t targets rule src/ninja.cc:683`을 더함. `depth`는 값만 정하고 이어 가므로 아님. `ninja -t targets`는 사슬이 `if (argc >= 1)` 안이라 커맨드로 남음 |
| ninja `-d`, `-w` | outOfScope | 커맨드가 아님으로 정함. `notCommands`에 `DebugEnable`, `WarningEnable`. `-t list`도 옵션 값을 글자와 견주는 것이라 아님 |
| leveldb | `leveldbutil dump` | 그대로. 갈래가 `ok`에 담고 이어 가지만 사슬 뒤에 `return`뿐이라 2장 5번으로 커맨드 |
| lz4 | 동작 방식은 outOfScope | 커맨드가 아님으로 정함. `-z`, `-d`, `-t`, `-b`, `--list`와 실행 이름(`unlz4`, `lz4cat`, `lz4c`)은 `mode` 변수만 정하고, 일은 `main` 끝의 `if (mode == …)` 사슬이 다른 옵션(`-m`, `-l`)과 섞어 고름. 옵션이 정한 값을 나중에 나누는 것이라 서브커맨드 낱말이 없고, 실행 이름은 저장소 함수 `exeNameMatch`로 견줌. 모두 `lz4` 실행 파일 커맨드에서 닿음. `notCommands`에 모드 핸들러 여섯(`BMK_benchFiles` 등) |
| cpp-mini | CLI 6개 | `mini table`을 뺌(`notCommands`). 아래에 이름 표가 있고 `dispatch`가 낱말 없이 제 일을 하지 않는 묶음이라서. CLI는 5개 |

- 찾은 방법: ninja는 `src/ninja.cc`의 `kTools`, `ReadFlags`, `ToolTargets`, `DebugEnable`, `WarningEnable`, `ChooseTool`과 도구 함수 17개를 손으로 읽었고 `grep`으로 `argv[0]`과 `mode ==` 비교를 찾아 다른 사슬이 없음을 봤다. leveldb는 `db/leveldbutil.cc` 전체, lz4는 `programs/lz4cli.c`의 `main`(498~1032줄)을 읽었다. 새로 적은 함수 아홉(ninja 셋, lz4 여섯)의 key와 줄은 C1-2의 스캔 출력(`ninja-scan.json`, `lz4-scan.json`)과 같다. C1 함수 수에 들지 않게 `stage: "C2"`로 적었다
- `watch/cpp/*.json`의 줄 수: ninja C2 커맨드 18, 인라인 1, `notCommands` 4. leveldb C2 커맨드 1. lz4 C2 커맨드 0, `notCommands` 6

## 7. 확인한 것

| 확인 | 결과 |
|---|---|
| 고정 사례 빌드, gcc 13 | `cmake -G Ninja`와 ninja로 configure와 빌드 3.4초(14:40, 부하 평균 1분 값 5.7). shim까지 `-Wall -Wextra`, 경고 0 |
| 고정 사례 빌드, clang 18 | `CC=clang CXX=clang++`, 3.9초. shim까지 `-Wall -Wextra`, 경고 0 |
| 실행 | 다섯 실행 파일의 커맨드와 음성 사례를 gcc 빌드에서 44번, clang 빌드에서 3번 돌려 기대한 출력과 종료 코드가 나옴(`optc -t nope` 2, `c11tool remote` 106 등). `mhello`, `mver`, `mquiet`은 심볼릭 링크로 돌림 |
| 정답과 `cxxscan` | C1-2의 `cxxscan`을 번역 단위마다 따로 돌려(10개, 3.6초, 부하 평균 5.3) 합친 출력과 견줌. 함수 49개의 위치가 모두 같고, 부르는 곳 78곳(쌍 65)이 모두 같음. 한꺼번에 돌리면 USR로 합쳐 함수가 45개(`main`과 static `usage`, 4장). C2 엣지 9개는 스캐너의 함수 참조(표 원소 8곳, `callback(c11::remote_add)` 1곳)와 함수 포인터 필드 호출 4곳으로 봄. 멤버 함수 포인터 호출 `(this->*e.run)(args)`는 libclang에서 대상 참조가 없어 손으로 봄. 두 번 돌린 출력이 바이트 단위로 같음 |
| 대조 스크립트 | 정답대로 만든 흉내 데이터는 `--stage all`에서 함수 49/49, 엣지 74/74, 커맨드 31/31과 인라인 2/2, 종료 0. 경로, 등록 위치, 동사를 하나씩 바꾸거나 `notCommands` 20개에 맞는 커맨드를 넣으면 각각 이유를 붙여 놓친 커맨드로 나오고 종료 1 |
| 다른 정답 파일 | C1-2의 흉내 데이터(`sim-*.json`)로 기본 `--stage C1`의 결과가 바꾸기 전과 같음(cpp-mini 함수 48/48, 커맨드 2/2, ninja 함수 75/75, 표본 28/29). `--stage all`에서 lz4와 ninja에 더한 함수 아홉이 모두 위치로 맞음 |
| 한국어 문서 | `slop_scan.py --info` WARN 0 |

단계 A는 `scripts/check.sh`를 돌리지 않았다(건드린 파일이 고정 사례 폴더, `watch/cpp/`, 이 문서, `scripts/cpp-compare.mjs`의 CLI 함수뿐).

## 8. 열린 질문

1. 표 포인터 호출과 함수 값 넘김의 엣지 종류. 정답에는 C1-2와 같이 표 포인터 호출을 `dyn`(`via` 표 이름)으로, `callback(c11::remote_add)`을 `call`로 적었다. Rust는 함수 안에서 함수 값을 참조하면 `call` 엣지가 된다. C2-1이 정한 대로 고친다
2. 2장 6번의 예외(낱말 없이도 제 일을 하는 위 단계는 커맨드로 남김)는 Rust의 묶음 규칙과 다르다. ninja `-t targets` 때문에 넣었다. 받아들일지
3. cpp-mini의 `mini table`을 뺀 것(C1-2의 정답을 바꿈)
4. `argv[0]`으로 고르는 커맨드의 경로가 실행 파일 이름 없이 시작하는 것(`mhello`). 같은 표를 `argv[1]`로도 찾으면 `mbox mhello`도 있어서 커맨드가 둘이 됨
5. 옵션 값 표의 경로 형식 `ninja -t browse`(옵션 글자를 낱말로 넣음). C1-2가 쓴 그대로다
6. `std::map`과 `unordered_map` 표, 매크로로 만든 표는 다루지 않았다. C2에 넣을지 C3로 미룰지
7. shim을 따로 빌드해 저장소 함수에서 빼는 방식. 다른 C2 묶음(gtest, Catch2, cpp-httplib 흉내)도 같은 방식으로 맞출지. 헤더 전용 라이브러리를 저장소에 넣어 둔 경우(진짜 CLI11의 `CLI11.hpp`)는 라이브러리 함수가 저장소 함수가 되므로 `[cpp]` 제외 경로로 빼야 함
8. CLI11 `App`의 이름 글자가 타깃 이름과 다를 때 어느 것을 쓸지. Rust를 따라 글자를 쓰기로 했고, 고정 사례는 둘이 같아서 이 규칙을 시험하지 않음
