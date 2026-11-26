# C/C++ C2단계 C2-4 설계: HTTP와 gRPC

계획: `docs/PLAN-cpp.md`의 C2-4(cpp-httplib, Crow, Drogon, Boost.Beast 라우트와 gRPC C++ 생성 서비스의 override). 작업 폴더는 worktree `c2-4`(브랜치 `sC2-4`, 시작 커밋 `d694123`). 이 문서는 A 단계(고정 사례, 정답, 설계)의 결과다. C1-1의 `crates/atlas-cpp`가 main에 들어오면 B 단계에서 이 규칙대로 만든다. 측정은 2026-11-26 14:31부터 14:56까지(UTC) 개발 VM(8코어, 메모리 31GB)에서 했고, 다른 묶음 다섯이 같은 VM에서 일하던 때다(부하 평균 1분 값 2.8~7.6). `<scratch>`는 이 묶음의 scratch 폴더(`wC2-4`)다.

## 1. 만드는 데이터

Rust 추출기(`crates/atlas-extract/src/adapters.rs`)의 axum, actix-web, tonic과 같은 꼴로 만든다. 데이터 형식은 `repo-atlas/1` 그대로이고 새 필드는 없다.

| 무엇 | 데이터 | Rust에서 같은 것 |
|---|---|---|
| HTTP 라우트 | 커맨드 `{id: "GET /api/orders", group: "HTTP API", verb: "GET", label: "/api/orders", root: 핸들러, desc: 핸들러의 문서 주석 첫 문장, reg: "파일:줄"}` | axum `Router::route`, actix-web `.to(h)` |
| 동사 제약이 없는 라우트 | `verb: "ANY"` | actix-web `web::resource("/ping").to(ping)` |
| 저장소 함수가 없는 라우트 | 커맨드를 만들지 않고 보고서 `adapters.inlineHandlers`에 `"GET /health src/x.cpp:81"` | axum의 클로저와 `fallback`, `nest_service` |
| 대체 처리, 정적 파일 | `inlineHandlers`에 `"FALLBACK 파일:줄"`, `"SERVICE /static 파일:줄"` | axum `fallback`, `nest_service(ServeDir)` |
| gRPC 서비스 메서드 | 커맨드 `{id: "gRPC Inventory.GetStock", group: "gRPC", verb: "gRPC", label: "Inventory.GetStock", root: override한 메서드, reg: 그 정의의 줄}` | tonic 생성 trait의 impl 메서드 |
| 클라이언트 요청 | 요청하는 함수에서 핸들러로 `net` 엣지, `via: "GET /api/orders ⇢"` 또는 `"gRPC Inventory.GetStock ⇢"`, `conf: "inferred"` | reqwest 요청, tonic `XClient` 호출 |
| 셈 | 보고서 `adapters.routes`, `adapters.rpcs`, 맞는 라우트가 없는 요청은 `adapters.unmatchedRequests` | 같음 |

- 라우트에 함수를 넘기는 곳(`svr.Get("/x", list_orders)`, `&Orders::list`, `&metrics`)은 등록이지 호출이 아니다. 그 참조 위치를 Rust의 `Found.skip`처럼 모아서, C2-1의 콜백 등록 엣지가 `install_routes → list_orders`를 만들지 않게 한다
- 라우트에 넘긴 람다 안의 호출은 PLAN-cpp대로 감싼 함수의 C1 `call` 엣지로 둔다(`install_routes → OrderApi::create`). Rust는 axum 라우트 인자 안의 참조를 모두 `skip`에 넣지만, C++에서는 C1이 이미 정한 엣지를 C2가 지우지 않는다(7장 질문 2)
- 시험 코드가 만든 서버의 라우트는 진입점이 아니다(Rust의 `in_tests`). C++에서는 C2-2가 시험으로 정한 타깃(`add_test`, 시험 프레임워크)의 라우트를 뺀다

## 2. 공통 규칙

### 2.1 핸들러와 루트

라우트 인자의 핸들러 식을 암시적 변환(`UnexposedExpr`, `ImplicitCastExpr`, `CXXConstructExpr`, `MaterializeTemporaryExpr`, `CXXBindTemporaryExpr`)을 벗겨 본다.

| 핸들러 식 | 루트 | 고정 사례 |
|---|---|---|
| 함수 이름, `&함수`, `&Class::method`(`DeclRefExpr`가 저장소 함수를 가리킴) | 그 함수 | `svr.Get("/api/orders", list_orders)`, `ADD_METHOD_TO(Orders::list, …)` |
| `std::bind(&OrderApi::clear, &api, _1, _2)` | 인자 안의 첫 저장소 함수(Rust `functions_in`의 첫째) | `DELETE /api/orders` |
| 람다(`LambdaExpr`)가 저장소 함수를 하나만 부름 | 그 함수 | `[&api](…) { api.create(req, res); }` |
| 람다가 저장소 함수를 부르지 않음 | 없음. `inlineHandlers` | `GET /health` |
| 람다가 서로 다른 저장소 함수를 둘 이상 부름 | 없음. `inlineHandlers` | `PATCH /api/orders/:id`(audit, show_order) |
| 같은 함수 안에서 람다로 초기화한 지역 변수(`const auto restock = […]`) | 람다와 같은 규칙. 한 단계만 따라감 | `PUT /api/stock/:sku` |
| 그 밖(매개변수, 멤버 변수, 다른 함수가 돌려준 값) | 없음. `inlineHandlers` | 없음 |

- 람다 규칙은 Rust 14단계 MCP의 클로저 규칙(`ToolRoute::new_dyn`, 저장소 함수 하나면 그 함수, 둘 이상이면 인라인)과 같다. "저장소 함수"는 지도에 드는 함수(`exclude` 밖, 시험이 아님)이고, 같은 함수를 여러 번 불러도 하나로 센다
- 람다를 루트로 삼지 않는 이유: 람다는 함수가 아니라 데이터에 id가 없다(PLAN-cpp). 감싼 함수(`install_routes`)를 루트로 삼는 안도 봤지만, 라우트 여럿이 한 루트를 가지게 되고 그 커맨드의 닿는 범위가 모든 람다의 합이 되어 버린다. 라우트를 잃지 않도록 인라인 보고에는 동사, 경로, 줄을 남긴다
- 공개 저장소 file-server에서는 라우트 18개 중 15개가 저장소 함수 하나를 부르는 람다라서 이 규칙으로 핸들러가 정해진다(5장)

### 2.2 경로 글자

- 첫 인자가 글자 그대로(`StringLiteral`, `R"(…)"` 포함, `std::string` 생성자로 감싼 것 포함)일 때만 라우트로 본다. `clang_Cursor_Evaluate`가 `CXEval_StrLiteral`을 주거나 토큰을 풀어 읽는다
- `v2 + "/orders"`처럼 글자가 아니면 커맨드를 만들지 않는다. Rust axum도 `string_in`이 없으면 건너뛴다(고정 사례 `httplib_main.cpp:89`)
- 경로는 쓴 그대로 둔다. cpp-httplib의 `:sku`와 정규식 `(\d+)`, Crow의 `<int>`, Drogon의 `{id}`를 바꾸지 않는다. Rust도 `{sku}`를 그대로 둔다
- 블루프린트 접두어와 Drogon `METHOD_ADD`의 클래스 경로는 Rust의 `nest`, `scope`처럼 앞에 붙인다(`join_path`와 같은 규칙)

### 2.3 프레임워크 판별

헤더의 위치가 아니라 부른 선언의 한정 이름으로 판별한다. `clang_getCursorReferenced`로 얻은 메서드의 의미상 부모(`clang_getCursorSemanticParent`)를 이름공간까지 올라가 `httplib::Server`, `crow::Crow`, `crow::Blueprint`, `drogon::HttpAppFramework`, `drogon::HttpController`, `boost::beast::http`, `grpc::Service`인지 본다. 템플릿 인스턴스는 `clang_getSpecializedCursorTemplate`로 원래 템플릿을 얻는다. Rust가 SCIP 심볼의 패키지 이름(`axum`, `actix-web`, `tonic`)으로 판별하는 것과 같다.

- 이름이 같은 저장소 클래스의 메서드(고정 사례 `Cache::Get`, `Hooks::registerHandler`)는 라우트가 아니다
- 라이브러리 헤더가 저장소 안에 있어도(`third_party/httplib.h`, file-server) 이름은 같으므로 판별은 같다. 그 헤더의 함수를 지도에서 빼는 것은 `atlas.toml`의 `exclude`가 한다

### 2.4 등록 위치

`reg`는 라우트를 등록한 호출의 이름이 있는 줄이다. Rust와 같다. 매크로로 등록하면(`CROW_ROUTE`, `ADD_METHOD_TO`) 호출 커서의 펼침 위치(`clang_getExpansionLocation`), 곧 매크로를 쓴 줄이다. 메서드 사슬(`svr.Get(…).Get(…)`)은 각 호출의 이름 줄이다. gRPC는 override 정의의 이름이 있는 줄이고, 클래스 밖에서 정의하면 그 정의의 줄이다(Rust tonic은 impl 메서드의 줄). Beast는 `target()` 비교가 있는 줄이다.

### 2.5 커맨드 id가 겹칠 때

Rust는 `commands.retain(|c| seen_cmd.insert(c.id.clone()))`로 id가 같은 두 번째 커맨드를 버린다. C++ 저장소는 실행 파일 여럿이 같은 경로를 가질 수 있다(고정 사례의 `GET /orders`는 Crow, Drogon, Beast 셋). 그래서 같은 `동사 경로`가 둘 이상의 타깃에 있으면 모두의 id 뒤에 ` (타깃)`을 붙이고(`GET /orders (shop_crow)`), 한 타깃 안에서 겹치면 둘째부터 ` #2`를 붙이자고 제안한다(clap의 `commandCollisions`와 같은 꼴). `label`은 경로 그대로다. 대조 스크립트는 id를 보지 않는다(7장 질문 3).

### 2.6 클라이언트 요청의 net 엣지

Rust의 HTTP 클라이언트와 gRPC 클라이언트 규칙을 그대로 쓴다.

- `httplib::Client`의 `Get`, `Post`, `Put`, `Patch`, `Delete`, `Options` 호출: 동사는 메서드 이름, 경로는 첫 인자의 글자(Rust `url_path`). 같은 동사나 `ANY`이고 경로가 맞는 라우트마다 `net` 엣지. 경로 맞추기는 Rust `route_matches`에 `<…>`(Crow), `(…)`(정규식 묶음 하나가 한 조각일 때)를 매개변수 조각으로 더한다
- gRPC: 생성된 바깥 클래스(2.7) 안의 `StubInterface`, `Stub`의 메서드 호출. `AsyncX`, `PrepareAsyncX`는 `X`로 본다. 같은 서비스와 메서드 이름의 서버 메서드로 `net` 엣지. 서비스는 아는데 메서드가 없으면 `unmatchedRequests`에 `gRPC Inventory.X (파일:줄)`
- 이 두 엣지는 패키지 목록에 직접 적히지 않았지만 Rust의 tonic 어댑터가 서버와 클라이언트를 함께 다루므로 정답에 넣었다(7장 질문 4)

### 2.7 생성 코드의 위치

실제 저장소에서 protoc와 `grpc_cpp_plugin`은 `*.pb.h`, `*.grpc.pb.h`를 빌드 폴더에 만든다. 저장소 밖이라 그 함수는 지도에 들지 않는다(tonic의 `OUT_DIR`과 같음). 고정 사례는 손으로 쓴 생성 코드를 `shim/gen/`에 두고 `shim/` 전체를 `atlas.toml`의 `exclude = ["shim/"]`로 뺀다. 생성 코드를 저장소에 커밋한 저장소를 위해 `*.pb.h`, `*.pb.cc`, `*.grpc.pb.h`, `*.grpc.pb.cc`를 기본으로 뺄지는 7장 질문 6이다.

## 3. 프레임워크별

### 3.1 cpp-httplib

| 커서 | 데이터 |
|---|---|
| `CallExpr`, 참조가 `httplib::Server`의 `Get`, `Post`, `Put`, `Patch`, `Delete`, `Options`(`SSLServer`도 이 메서드를 물려받음) | `HTTP API` 커맨드. 동사는 메서드 이름의 대문자. 인자 0은 경로, 마지막 인자는 핸들러(2.1). `Post`, `Put`의 `ContentReader` 핸들러(매개변수 셋)도 같음 |
| `set_error_handler(h)` | `inlineHandlers`에 `FALLBACK 파일:줄` |
| `set_mount_point("/static", dir)` | `inlineHandlers`에 `SERVICE /static 파일:줄` |
| `set_exception_handler`, `set_pre_routing_handler`, `set_post_routing_handler`, `set_logger` | 보고하지 않음. 경로도 대체 응답도 아님 |
| `httplib::Client`의 같은 이름 메서드 | 라우트가 아님. 2.6의 요청 |

### 3.2 Crow

`CROW_ROUTE(app, "/x")`는 `app.template route<…>("/x")`, `CROW_BP_ROUTE(bp, "/x")`는 `bp.new_rule_tagged<…>("/x")`로 펼쳐지고, 그 뒤에 `.methods(…)`와 `operator()(핸들러)`가 붙는다. 매크로 이름이 아니라 펼쳐진 호출로 찾는다. 그래야 `app.route_dynamic("/x")`처럼 매크로 없이 쓴 것도 같은 규칙이 된다.

- 바깥 `CallExpr`의 참조가 `crow` 이름공간 클래스의 `operator()`이면, 그 첫 자식(부르는 대상 식)을 내려가며 `methods`의 인자와 `route`, `route_dynamic`, `new_rule_tagged`, `catchall_route` 호출을 찾는다. 핸들러는 `operator()`의 인자
- 동사: `"POST"_method`(`UserDefinedLiteral` 안의 글자), `crow::HTTPMethod::Post`(`EnumConstantDecl` 이름의 대문자). `.methods`가 없으면 `GET`(Crow의 기본). 동사 둘이면 커맨드 둘
- 블루프린트: 받는 쪽 `DeclRefExpr`가 가리키는 `VarDecl`의 초기화가 글자 인자 하나인 생성자면 그 글자가 접두어. 저장소 전체에서 `crow::Crow::register_blueprint(bp)`와 `crow::Blueprint::register_blueprint(child)`를 `VarDecl`의 USR로 이어 앱에서 내려오는 나무를 만들고, 경로는 `"/" + 접두어 + 규칙`(중첩은 `부모 + "/" + 자식`). 어느 앱에도 붙지 않은 블루프린트의 라우트는 서비스되지 않으므로 커맨드가 아님(고정 사례 `draft`). 접두어를 읽지 못하면(매개변수로 받은 블루프린트) 커맨드를 만들지 않음
- `CROW_CATCHALL_ROUTE(app)`(`catchall_route`): `inlineHandlers`에 `FALLBACK 파일:줄`
- `CROW_WEBSOCKET_ROUTE`, 미들웨어(`App<Middlewares…>`)는 다루지 않음

### 3.3 Drogon

- `HttpController`: 클래스의 `CXXBaseSpecifier`가 `drogon::HttpController<T>`(또는 `HttpController<T, false>`)인 클래스. `METHOD_LIST_BEGIN`이 만든 static 메서드 `initPathRouting` 안의 `registerMethod` 호출을 읽는다. 인자 0 `&Class::method`가 핸들러, 인자 1이 경로, 인자 2(`InitListExpr`)가 제약, 인자 3 `true`(`METHOD_ADD`)면 경로 앞에 `/이름공간/클래스`(한정 이름의 `::`를 `/`로, 대소문자 그대로. 고정 사례 `/api/v1/Orders/stats`)를 붙임. `ADD_METHOD_TO`는 인자 3이 `false`
- 제약 목록: `drogon::HttpMethod` 열거값(`Get`, `Post`, `Head` …)은 동사, 글자는 필터 이름이라 동사가 아님(`"AuthFilter"`). 동사가 없으면 Drogon은 모든 동사를 받으므로 `ANY`
- `app().registerHandler(경로, 핸들러, {제약})`: 참조가 `drogon::HttpAppFramework::registerHandler`. 제약과 동사는 위와 같음. 핸들러가 함수 주소면 그 함수, 람다면 2.1
- 메서드 목록에 없는 메서드(`Orders::archive`)는 커맨드가 아님. `initPathRouting` 안의 `&Orders::list`는 등록이라 엣지가 아님(`notEdges`)
- 경로의 `?` 뒤(Drogon의 질의 매개변수 `?name={name}`)는 Rust `url_path`처럼 떼고, `{id}`는 그대로
- `HttpSimpleController`의 `PATH_ADD`, `WebSocketController`의 `WS_PATH_ADD`, `registerHandlerViaRegex`는 고정 사례에 없고 B 단계에서 같은 규칙으로 더할 수 있음

### 3.4 Boost.Beast

Beast에는 라우터가 없고, 프로그램이 `req.method()`와 `req.target()`을 읽어 직접 나눈다. 믿고 읽을 수 있는 꼴만 라우트로 본다.

| 꼴 | 결과 | 고정 사례 |
|---|---|---|
| `if` 조건에 `req.target() == "/글자"`(`BinaryOperator`나 `operator==` 호출, 좌우 어느 쪽이든) | 경로. `target`은 의미상 부모가 `boost::beast::http`의 `header`, `message`, `request`인 메서드 | `/status`, `/orders`, `/metrics` |
| 같은 조건에 `&&`로 `req.method() == http::verb::get` | 그 동사(`delete_`는 `DELETE`) | `GET /status`, `POST /orders` |
| `switch (req.method())`의 `case http::verb::get:` 안 | 그 동사 | `GET /orders`, `DELETE /orders` |
| 동사 비교가 없음 | `ANY` | `ANY /metrics` |
| 같은 함수 안에서 `req.target()`으로 초기화한 지역 변수와의 비교 | 위와 같음. 한 단계만 따라감 | `ANY /version` |
| `then` 쪽이 `return f(req)`나 저장소 함수 하나만 부르는 문장 | 루트 `f` | |
| `then` 쪽이 저장소 함수를 부르지 않거나 둘 이상 부름 | `inlineHandlers` | `ANY /teapot` |

읽지 않는 것과 이유.

- 접두어 비교(`starts_with`, `rfind(p, 0) == 0`, `find`, `substr`): 정해진 경로가 아니다(고정 사례 `/files/`). 커맨드도 인라인 보고도 하지 않는다
- 조건 없는 마지막 `return not_found(req)`: 대체 처리라는 근거가 이름뿐이라 FALLBACK으로 보고하지 않는다
- `if (req.method() != verb::get) return …;` 뒤의 비교: 앞선 이른 반환까지 따라가야 해서 읽지 않는다. 그 뒤 비교는 `ANY`가 된다. 실제 동사보다 넓게 적힐 수 있다
- `||`로 묶은 여러 경로, `is_path(req, "/x")` 같은 도우미 함수, `std::map<std::string, Handler>`에 경로를 넣고 `target()`으로 찾는 표, `boost::urls`로 파싱한 경로: 고정 사례에 없고 A 단계에서 정하지 않는다. 표는 C2-3의 `{"이름", 함수}` 표 읽기와 같은 방법을 쓸 수 있다(7장 질문 7)
- `req.target()`이 아닌 글자 비교(`is_root`의 `dir == "/"`)는 라우트가 아니다

### 3.5 gRPC C++

`grpc_cpp_plugin`이 만드는 꼴: 서비스마다 바깥 클래스(`class Inventory final`, static 메서드 `service_full_name()`)가 있고, 그 안에 클라이언트의 `StubInterface`와 `Stub`, 동기 API의 `Service`(`::grpc::Service`를 상속), 메서드마다 `WithCallbackMethod_X<BaseClass>` 템플릿, 그것을 겹친 `typedef … CallbackService`가 있다. 고정 사례의 `shim/gen/shop.grpc.pb.h`는 이 꼴을 손으로 썼다.

- 서버 클래스: 기반을 따라 올라가 `grpc::Service`에 닿는 저장소 클래스
- 서비스 메서드: 그 클래스의 메서드 중 `clang_getOverriddenCursors`의 결과 M이 있는 것. M의 의미상 부모 P(템플릿 인스턴스면 원래 템플릿)가 생성된 바깥 클래스 O(`service_full_name`이 있는 클래스) 바로 안에 있어야 함. 동기 `Service`의 메서드와 콜백의 `WithCallbackMethod_X`의 메서드가 모두 여기에 듦
- label은 `O의 이름 + "." + 메서드 이름`(`Inventory.GetStock`). C++ 메서드 이름이 이미 .proto의 이름이라 Rust의 `camel` 변환이 필요 없음
- 커맨드가 아닌 것: override하지 않은 메서드(`Track`, `Refund`. 생성 코드의 기본 구현만 있음), 클라이언트 `StubInterface`의 override(`FakeInventoryStub`. `grpc::Service`의 자손이 아님), 생성되지 않은 기반의 같은 이름 가상 함수(`LegacyInventory`), 서비스 클래스의 다른 메서드(`lookup`)
- 한 서비스에 구현 클래스가 여럿이면 Rust처럼 서버에 등록한 것을 고른다. `grpc::ServerBuilder::RegisterService(&x)`의 인자 타입이 그 클래스인 것만 남기고, 등록을 찾지 못하면 모두 남김
- 비동기 API(`AsyncService`, `RequestGetStock`과 `CompletionQueue`의 상태 기계): 핸들러가 사용자가 만든 `CallData` 클래스에 흩어져 있어 믿고 정할 수 없다. 고정 사례에 넣지 않았고, B 단계에서는 보고서에 서비스 이름만 남기는 것을 제안한다
- 서비스 메서드를 값 객체로 부르는 시험 호출(`inventory.GetStock(…)`)은 C1-2 규칙대로 `call`(값 객체의 가상 호출)

## 4. 고정 사례 `fixtures/cpp-http`

정적 라이브러리 `shop_core`(가게의 재고와 주문), 실행 파일 `shop_httplib`, `shop_crow`, `shop_drogon`, `shop_beast`, `shop_grpc`, 시험 실행 파일 `shop_route_test`(`add_test`). 파일 18개(정답 제외), 1,598줄. 그중 `shim/`이 7개 863줄, `src/`와 `tests/`가 8개 672줄.

```
cmake -S fixtures/cpp-http -B <build> -G Ninja
ninja -C <build>            # <build>/compile_commands.json(항목 7)도 생김
<build>/shop_httplib; <build>/shop_crow; <build>/shop_drogon; <build>/shop_beast; <build>/shop_grpc; <build>/shop_route_test
```

`shim/`은 직접 쓴 흉내이고 라이브러리 코드를 옮기지 않았다. 감지기가 보는 이름과 꼴(이름공간, 클래스, 메서드 이름, 매크로가 펼쳐지는 호출, 생성 코드의 중첩 클래스)만 맞추고, 요청은 소켓 없이 프로세스 안에서 돈다(`Server::handle`, `Crow::handle`, `HttpAppFramework::handle`). CMake에서 `SYSTEM` include로 넣어 설치된 라이브러리처럼 보이게 했다. 실제 Drogon과 다른 점이 하나 있다. 실제 Drogon은 컨트롤러를 객체 등록표로 만들지만, shim은 `METHOD_LIST_END`가 static 데이터 멤버 하나로 `initPathRouting`을 줄에 세운다(`drogon_main.cpp:23`, `notFunctions`).

| 항목 | 경우 | 정답 | 아닌 것(음성 사례) |
|---|---|---|---|
| cpp-httplib | 함수, 메서드 사슬, 정규식 경로, 람다 하나, `std::bind`, 변수에 담은 람다, `Options` | 커맨드 7 | 저장소 함수를 부르지 않는 람다, 둘을 부르는 람다(인라인 2), 글자가 아닌 경로 `v2 + "/orders"`, `httplib::Client::Get`(net 엣지), 같은 이름의 `Cache::Get`, 시험 타깃의 `POST /test/echo` |
| | `set_error_handler`, `set_mount_point` | 인라인 `FALLBACK`, `SERVICE /static` | |
| Crow | `CROW_ROUTE` 함수와 람다, `"POST"_method`와 `"PUT"_method`, `crow::HTTPMethod::Get`, `<int>`, 블루프린트 둘(중첩) | 커맨드 6 | 람다 `GET /`(인라인), `CROW_CATCHALL_ROUTE`(인라인 `FALLBACK`), 등록하지 않은 블루프린트 `draft` |
| Drogon | `ADD_METHOD_TO` 넷(동사 둘, 필터 글자), `METHOD_ADD`의 클래스 경로, `registerHandler` 함수 주소와 동사 없는 람다 | 커맨드 7 | 람다 `GET /health`(인라인), 목록에 없는 `Orders::archive`, 같은 이름의 `Hooks::registerHandler` |
| Boost.Beast | `&&` 비교 둘(차례 바뀜), 동사 없는 비교, `switch` 둘, 지역 변수 | 커맨드 6 | 그 자리에서 응답을 만드는 `/teapot`(인라인), 접두어 `/files/`, 마지막 `not_found`, `is_root` |
| gRPC | 동기 단항, 서버 스트림, 클라이언트 스트림(클래스 밖 정의 둘), 콜백 단항, 콜백 서버 스트림 | 커맨드 5 | override하지 않은 `Track`과 `Refund`, `FakeInventoryStub`, `LegacyInventoryImpl`, `lookup`, `RegisterService` 호출 |
| 클라이언트 | `httplib::Client::Get("/api/orders")`, `StubInterface::GetStock` | net 엣지 2 | |

정답 수(`expected.json`, `complete: true`, `routesComplete: true`):

| 단계 | 항목 | 수 |
|---|---|---|
| C1 | 함수 | 73(main 6 포함, 헤더 inline 1) |
| C1 | 엣지 | 112(`call` 111, `dyn` 1: `remote_stock → FakeInventoryStub::GetStock`) |
| C1 | 커맨드 | 6(실행 파일마다 main) |
| C2 | HTTP API 커맨드 | 26(httplib 7, Crow 6, Drogon 7, Beast 6) |
| C2 | gRPC 커맨드 | 5 |
| C2 | 인라인 보고 | 8 |
| C2 | `net` 엣지 | 2 |
| | 있으면 안 되는 함수, 엣지, 커맨드 | 6, 17, 14 |

## 5. 공개 저장소 `watch/cpp/file-server.json`

| 항목 | 내용 |
|---|---|
| 저장소 | lvv123/file-server(main), 커밋 `3e1795f`(2026-11-04), MIT |
| 고른 이유 | cpp-httplib를 직접 쓰는 작은 응용 프로그램(소스 약 6,300줄). 라우트 18개가 `FileServer::register_routes` 한 함수에 있고, 2.1의 규칙을 시험할 꼴이 모두 있음(저장소 함수 하나를 부르는 람다 15, `ContentReader` 람다, 여럿을 부르는 람다, 정규식 경로, 같은 동사와 경로의 두 번 등록, `set_error_handler`, `set_exception_handler`). `third_party/`에 httplib.h, json.hpp, sqlite3을 넣어 두어 아무것도 더 받지 않고 configure됨 |
| 버린 후보 | yhirose/cpp-httplib의 `example/`(라우트 핸들러가 모두 저장소 함수를 부르지 않는 람다라 루트 규칙을 볼 수 없음), Crow와 Drogon의 예제(asio, jsoncpp, trantor가 이 VM에 없어 configure되지 않음. 라이브러리를 더 받아야 함), gRPC 서버(grpcpp 헤더와 protoc가 이 VM에 없음) |
| 빌드 | `cmake -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` 0.44초, `ninja -k 0` 94.85초(부하 평균 1분 값 5.41에서 7.63). 컴파일 명령 34항목(파일 34). Windows에서 개발한 저장소라 gcc 13에서 `src/fsops.cpp` 하나가 컴파일 오류(`_WIN32` 안의 상수를 Linux 경로에서도 씀). 그래서 실행 파일은 링크되지 않음. 나머지 33개 번역 단위는 컴파일됨 |
| 정답 | HTTP API 커맨드 15, 인라인 3(`PUT /api/upload/chunk` 둘째 등록, `GET /(.*)`, `FALLBACK`), main 커맨드 2(C1), 함수 18 |
| 찾은 방법 | `register_routes`(62~200줄)를 손으로 읽어 적고, 핸들러 정의 줄은 grep으로 찾음. `cxxscan`(libclang 18)으로 저장소를 스캔(141.16초, 최대 메모리 471,660KB)해 람다 안 호출 대상과 정의 위치가 손으로 읽은 것과 모두 같음을 확인함. libclang은 `src/fsops.cpp`에서 오류 5개, 나머지 33개에서 오류 0. 저장소에서 `httplib::Server`를 쓰는 곳은 `src/server.cpp` 하나 |
| 추출기가 알아 둘 것 | `third_party/`를 `exclude`해야 httplib.h의 함수 수천 개가 지도에 들지 않음. 번역 단위 하나가 파싱 오류여도 나머지는 그대로 색인해야 함 |

## 6. C1-1에게 필요한 것

`crates/atlas-cpp`가 아래를 주면 C2-4는 Rust의 `adapters::find(ctx) -> Found`와 같은 꼴의 모듈 하나(`crates/atlas-cpp/src/http.rs` 같은 것)로 끝난다.

1. 번역 단위를 파싱한 채로 부르는 자리. 어댑터는 `clang::TranslationUnit`(또는 그 `Entity`)을 직접 걸어야 한다(글자 인자, `LambdaExpr`, `InitListExpr`, `CXXBaseSpecifier`, `SwitchStmt`와 `CaseStmt`, `BinaryOperator`의 연산자, 열거값, 매크로 펼침 위치). 그래서 TU를 버리기 전에 `fn on_tu(&mut self, tu: &TranslationUnit, ctx: &CppCtx)`를 부르고, 모든 TU가 끝난 뒤 `fn finish(self, ctx) -> Found`를 부르는 꼴을 바란다. 헤더는 여러 TU에서 보이므로 결과는 (파일, 위치)로 하나로 합친다
2. 함수 찾기: USR로 함수 번호(`by_usr`), (파일, 위치)를 감싸는 가장 안쪽 함수(`enclosing`. 람다 본문은 감싼 함수), 그 함수가 지도에 드는지(`is_graph`: `exclude` 밖, 시험이 아님), 함수의 id, 파일, 줄, 정의 범위, 문서 주석 첫 문장(`summary`, 커맨드의 `desc`)
3. 호출 걷기: 함수마다 C1이 만든 호출 곳(대상 USR, 위치, `call`인지 `dyn`인지). 람다의 "저장소 함수를 몇 개 부르나"는 람다 범위 안의 호출 곳으로 센다
4. 타깃: 함수와 파일의 타깃(CMake 타깃 이름), 타깃의 종류(실행 파일, 라이브러리, `add_test`로 등록한 시험). 커맨드 id가 겹칠 때(2.5)와 시험 타깃을 뺄 때 씀
5. 내보내는 자리: Rust `Found`와 같은 `skip`(등록 참조 위치. C2-1의 콜백 엣지가 이것을 봄), `extra`(엣지 `net`, `via`, `conf: "inferred"`), `commands`(`atlas_model::schema::Command`), 보고서 `adapters`(`routes`, `rpcs`, `inlineHandlers`, `unmatchedRequests`)
6. 파싱 옵션: 매크로 펼침 위치를 쓰려면 `clang_getExpansionLocation`이면 충분하고 `DetailedPreprocessingRecord`는 없어도 된다. 라이브러리 헤더의 선언(`httplib::Server::Get`)을 참조 대상으로 얻을 수 있어야 하므로 `exclude`나 시스템 헤더도 파싱은 해야 한다(함수 목록에서만 뺌)
7. scip-clang을 쓰기로 하면 override 관계(`relationships`의 `is_implementation`)와 참조는 그것으로 얻을 수 있다. 글자 인자와 조건식의 꼴은 SCIP에 없으므로 libclang은 여전히 필요하다

## 7. 리드에게 물을 것

1. 람다 핸들러의 루트: 저장소 함수 하나만 부르면 그 함수, 아니면 인라인(Rust 14단계 MCP 규칙)으로 정했다. 감싼 등록 함수를 루트로 삼는 쪽을 원하면 정답의 인라인 8과 file-server 3을 바꾼다
2. 라우트에 넘긴 람다 안의 전달 호출(`install_routes → OrderApi::create`)을 C1 `call` 엣지로 둔다. Rust axum은 라우트 인자 안의 참조를 `skip`해 이 엣지가 없다. 지우는 쪽이면 C1 정답 8개(httplib 5, Crow 2, Drogon 1)를 `notEdges`로 옮긴다
3. 커맨드 id가 겹칠 때 ` (타깃)`과 ` #2`를 붙이는 안(2.5). 지금 Rust는 둘째를 버린다
4. `httplib::Client`와 gRPC 스텁 호출의 `net` 엣지(2.6)를 C2-4가 만드는지. 정답에 2개 넣었다
5. 시험 타깃의 라우트를 빼는 일은 C2-2의 시험 판정(타깃 종류)에 기댄다. C2-2와 함께 정할 것
6. 저장소에 커밋한 생성 코드(`*.pb.h`, `*.grpc.pb.h`, `*.pb.cc`, `*.grpc.pb.cc`)를 기본으로 지도에서 뺄지
7. Beast의 `||` 경로, 이른 반환 `!=`, 경로 표(`std::map<std::string, Handler>`)를 B 단계에서 다룰지. 표는 C2-3의 표 읽기와 나눠 쓸 수 있음
8. 함수 핸들러를 넘긴 `set_error_handler(on_error)`를 커맨드(`FALLBACK`, 루트 `on_error`)로 만들지. 지금은 Rust처럼 인라인 보고만 한다

## 8. 확인한 것

| 확인 | 결과 |
|---|---|
| 고정 사례 빌드 | gcc 13.3.0과 clang 18.1.3 모두 `-Wall -Wextra` 경고 0(새 빌드 폴더에서 configure와 빌드를 합쳐 gcc 3.9초, clang 3.9초, 부하 평균 1분 값 4.9~5.4). 컴파일 명령 7항목. 실행 파일 여섯 모두 `0 bad`를 찍고 종료 코드 0(두 컴파일러 모두) |
| 손으로 쓴 정답과 스캐너 | `cxxscan`으로 고정 사례를 스캔(번역 단위 7, 오류 0). `shim/` 밖의 정의 69개 중 `= default` 하나를 뺀 68개의 위치가 정답과 같음. 스캐너는 main 여섯을 USR 하나로 합쳐 하나만 보이므로 나머지 main 다섯은 정답에만 있음. 저장소 함수로 가는 호출 쌍과 줄이 정답의 C1 `call` 111개와 모두 같음. 정답에만 있는 엣지는 `remote_stock → FakeInventoryStub::GetStock`(dyn) 하나이고, 스캐너가 대상을 정의가 없는 순수 가상 함수 `StubInterface::GetStock`으로 적기 때문 |
| 대조 스크립트 | `scripts/cpp-compare.mjs`에 함수 `compareRoutes` 하나와 부르는 줄 하나를 더함. 라우트 커맨드의 동사, 경로, 루트, 등록 줄을 보고, `complete`나 `routesComplete`면 정답에 없는 라우트를 실패로 셈. 정답으로 만든 흉내 데이터에서 `--stage all`이 함수 73/73, 엣지 114/114, 라우트 31/31, 인라인 8/8, 종료 0. 기본 `--stage C1`은 함수 73, 엣지 112, 커맨드 6을 모두 찾고 종료 0. 일부러 틀린 데이터(경로 하나, 등록 줄 하나, 서비스되지 않는 라우트 하나, 인라인 하나 빠짐)에서 넷을 모두 잡고 종료 1 |
| 공개 저장소 정답 | `file-server.json`을 같은 스크립트로 읽음(`--stage all`에서 라우트 15/15, 인라인 3/3). `fixtures/cpp-mini`, `ninja.json`도 바뀐 스크립트로 그대로 읽힘 |
| Rust 출력 | `crates/`, `viewer/`, `scripts/`의 다른 파일을 건드리지 않음. A 단계라 `scripts/check.sh`는 돌리지 않음 |
| 한국어 문서 | `slop_scan.py --info` WARN 0 |

## 9. 하지 못한 것

- 실제 cpp-httplib, Crow, Drogon, Beast, grpcpp 헤더로는 확인하지 않았다. shim의 꼴은 공개 문서와 기억으로 맞춘 것이고, B 단계에서 판별 규칙(한정 이름)이 실제 헤더와 다르면 고친다. file-server는 실제 httplib.h를 쓰므로 cpp-httplib의 이름은 그것으로 확인된다(`cxxscan`이 `src/server.cpp`의 호출 대상으로 `httplib::Server::Get`, `Post`, `Put`, `Delete`, `set_error_handler`를 보임)
- gRPC와 Crow, Drogon의 공개 저장소 정답은 없다. 이 VM에 grpcpp, asio, jsoncpp가 없고, 라이브러리를 더 받아 configure하는 데까지는 하지 않았다
- file-server는 Linux에서 링크되지 않아 실행 파일을 돌려 보지 못했다
