# C/C++ C2단계 C2-1 설계: 간접 엣지

계획: `docs/PLAN-cpp.md`의 C2-1(함수 포인터 대입과 표, 콜백 등록, `std::function`, `std::thread`/`std::async`/`pthread_create`, 큐와 조건 변수). 이 문서는 A 단계(고정 사례, 손으로 쓴 정답, 설계)의 결과다. B 단계에서 리드의 답으로 바뀐 것(한 쌍에 종류가 여럿이면 처음 것, 주기 루프의 TIMER 커맨드, 고정 사례와 정답의 수)은 `C2-1.md`에 있다. 추출기 코드는 C1-1의 `crates/atlas-cpp`가 main에 합쳐진 뒤 B 단계에서 쓴다. 작업 폴더는 worktree `c2-1`(브랜치 `sC2-1`, 시작 커밋 `d694123`)이고 `<scratch>`는 이 세션의 scratchpad 폴더다.

## 1. 요약

| 무엇 | 엣지 종류 | `via` | `conf` | Rust에서 같은 것 |
|---|---|---|---|---|
| 함수 포인터, 멤버 함수 포인터, `std::function`, `std::bind` 값을 부르는 곳 | `dyn` | 값을 꺼낸 곳의 이름(`kOps 표`, `g_logger 함수 포인터`, `Job::done_ 콜백`) | `inferred` | trait 객체의 메서드 호출(`dyn`, inferred) |
| 저장소 밖 함수(`std::sort`, `std::transform`, `std::find_if`)에 넘긴 함수 | `call` | 없음 | 없음 | 함수를 값으로 쓴 참조(`iter.map(f)`)가 `call` |
| `std::thread`, `std::jthread`, `std::async`(deferred만 준 것 제외), `pthread_create`, `vector<thread>::emplace_back`이 시작하는 함수 | `spawn` | 없음 | 슬롯을 거치면 `inferred` | `tokio::spawn`, `std::thread::spawn`의 인자 안 호출(`spawn`) |
| 큐에 넣고 조건 변수로 깨우는 함수에서 기다렸다 꺼내는 함수로 | `chan` | `{원소 타입} 채널 ⇢` | `inferred` | `Sender<T>::send`에서 `Receiver<T>`를 `recv`하는 함수로(`chan`, inferred) |
| 람다 본문의 호출 | 감싼 함수의 엣지(`call`, 스레드에 넘긴 람다면 `spawn`) | 없음 | 없음 | 클로저 본문의 호출 |

- C1-2가 함수 포인터 표에 적어 둔 `dyn`은 그대로 둔다. 바꿀 것은 `via` 글과 `conf`, 같은 쌍의 `call`과 `dyn`이 겹치는 한 곳(5장)
- 정답 수: 고정 사례 `fixtures/cpp-indirect` 함수 84, 엣지 93(C1 call 51, C2 dyn 26, spawn 10, chan 4, call 2), 있으면 안 되는 엣지 29. 공개 저장소의 간접 호출 곳은 lz4 17곳(엣지 27), leveldb 23곳(엣지 18), ninja 8곳(엣지 20)

## 2. 종류를 이렇게 정한 이유

Rust 추출기(`crates/atlas-extract/src/lib.rs`, `adapters.rs`)는 엣지를 세 길로 만든다.

1. 함수 안의 모든 참조가 `call`. 함수를 값으로 넘겨도(`map(f)`) 참조라서 `call`이다. 단 `tokio::spawn` 같은 spawn 호출의 인자 범위 안 참조는 `spawn`(`adapters.rs`의 `SPAWN_CRATES`, `SPAWN_NAMES`)
2. 저장소 안 trait의 메서드 참조는 구현마다 `dyn`, `inferred`(타입으로 좁힐 수 있으면 좁힘)
3. 어댑터가 더하는 엣지: 채널은 `Sender::send(T)`가 있는 함수에서 `Receiver<T>`를 `recv`하는 함수로 `chan`, `via`는 `{T} 채널 ⇢`, `inferred`

엔진에서 `chan`, `spawn`, `net`만 간접(촌수의 간접 단계, `EdgeKind::is_indirect`)이고 `dyn`은 직접이다. 터미널은 `dyn` 엣지에 `[via]`나 `[dyn 구현체]` 꼬리표를, 간접 엣지에 `via`나 `⇢`를 보인다(`crates/atlas-tui/src/draw.rs`의 `edge_tag`).

C/C++의 함수 포인터 호출은 같은 스레드에서 바로 부르고, 부르는 곳에서는 대상이 정해지지 않으며 저장소 안에서 담긴 함수 중 하나로 간다. trait 객체 호출과 같다(vtable도 함수 포인터 표다). 그래서 `dyn`, `inferred`이고 간접이 아니다. Rust처럼 "함수를 값으로 쓴 곳이 `call`"로 하면 C/C++에서는 틀린다. 고정 사례에서 함수를 값으로 쓴 (함수, 값) 쌍은 26개이고, 이 규칙은 그중 엣지가 아닌 10쌍(`run_fnptr -> twice` 등)을 잇는다. 함수 포인터와 표와 콜백의 `dyn` 26쌍 중에서는 값을 쓴 함수와 부르는 함수가 같은 7쌍만 (종류는 `call`로) 내고 19쌍(`apply_index`, `EventBus::publish`, `cpool_main` 등)을 놓친다. C/C++에서는 함수를 담는 곳(전역, 필드, 표)이 흔하고, 담는 함수와 부르는 함수가 다르기 때문이다. Rust의 클로저와 trait 객체는 대개 같은 함수 안이거나 trait 메서드로 이어진다.

저장소 밖 함수에 넘긴 함수는 그 호출이 끝나기 전에 그 안에서 불린다(`std::sort`의 비교 함수). 부르는 곳이 저장소 밖이라 값을 따라갈 수 없으므로 Rust처럼 넘긴 함수에서 `call`로 둔다. 람다를 넘기면 PLAN-cpp대로 본문의 호출이 감싼 함수의 `call`이 되는 것과 같은 결과다.

## 3. 찾는 법과 데이터

### 3.1 값의 흐름: 슬롯

함수 포인터, 표, 콜백, `std::function`, `std::bind`, 스레드 인자는 모두 "함수 값이 어디에 담겨 어디서 불리나"의 문제다. 하나의 흐름 분석으로 푼다. 흐름에 무관하고(대입 차례를 보지 않음) 필드 단위다(같은 구조체의 같은 필드는 객체가 달라도 하나).

- 슬롯: 함수 값을 담을 수 있는 선언. 키는 USR. `VarDecl`(전역, 정적 지역, 지역), `FieldDecl`, `ParmDecl`, 함수의 반환값(그 함수의 USR). 배열과 컨테이너(`std::vector`, `std::deque`, `std::queue`, `std::list`, `std::map` 등)는 원소를 따로 두지 않고 그 변수나 필드 하나로 셈
- 값의 출처(식 하나가 무엇을 내나): 함수를 가리키는 `DeclRefExpr`(앞의 `&`, 형 변환, `std::move`, `std::forward`, `std::ref`, `std::function` 생성자는 벗김)는 그 함수. `std::bind(F, ...)`, `std::bind_front`, `std::mem_fn(&C::F)`도 F. 변수나 필드를 가리키는 식은 그 슬롯. 배열 첨자, 컨테이너의 `at`, `operator[]`, `front`, `back`, `top`, 범위 for의 변수, `X.find()`로 얻은 반복자의 `->second`는 컨테이너 X의 슬롯. 저장소 안 함수의 호출은 그 함수의 반환 슬롯. `?:`는 양쪽. 람다는 아무것도 내지 않음
- 담는 곳: 변수 초기화, `=` 대입(`std::function::operator=` 포함), 집합체와 중괄호 초기화(필드 차례대로), 생성자 멤버 초기화 목록, 컨테이너의 `push_back`, `emplace_back`, `push`, `emplace`, `insert`, `push_front`, `operator[]`에 대입, 저장소 안 함수 호출의 인자에서 그 함수 매개변수로(가상 함수면 `dyn` 대상마다), `return`에서 반환 슬롯으로
- 이렇게 슬롯 사이의 그래프와 슬롯마다 처음 들어간 함수를 모으고, 고정점까지 퍼뜨린다. 슬롯 수는 저장소 크기에 비례하고 함수 값을 담는 슬롯은 적다(lz4 20, leveldb 17, ninja 21개 함수가 값으로 쓰임)

### 3.2 함수 포인터 호출

- 찾기: `CallExpr` 중 참조 커서가 `VarDecl`, `FieldDecl`, `ParmDecl`인 것(`fp(x)`, `h.on_event(v)`, `op(x)`), 참조가 비어 있고 피호출 식이 `(*fp)`, `(obj.*pm)`, `(this->*pm)`, 배열 첨자인 것, 참조가 `std::function::operator()`나 `std::_Bind`의 `operator()`인 것. C1-2 스캐너 출력에서 앞의 둘은 `calleeKind`가 `VarDecl`, `FieldDecl`, `ParmDecl`이거나 빈 칸으로 보임. 빈 칸에는 템플릿 안의 의존 이름 호출(leveldb `SkipList`의 `compare_`)과 placement new(`NoDestructor`)도 섞여 있어 피호출 식의 모양으로 가름
- 데이터: 피호출 식의 출처 슬롯에 모인 함수마다 `dyn`, `conf: "inferred"`. 대상이 없으면 엣지 없이 보고서에 "대상 없는 간접 호출"로 셈(leveldb의 C API 9곳, lz4의 `LZ4F_CustomMem` 6곳, 고정 사례 `g_hook`)
- 멤버 함수 포인터가 가상 함수를 가리키면(`&Base::run`) 그 메서드와 override 전부. 고정 사례와 세 저장소에 없어 정답은 없음

### 3.3 함수 포인터 표

- 배열(`const BinOp kOps[] = {add, sub, mul}`), `{"이름", 함수}` 구조체 배열(`kNamed`, C의 `kTasks`, ninja의 `kTools`), 멤버 함수 포인터 표(`kTransitions`)는 3.1의 배열 초기화와 집합체 초기화로 슬롯에 들어감. 따로 다루는 것은 `via`의 이름뿐(3.7)
- 표의 이름만 읽거나(`kNames`), 함수 칸을 견주거나(`count_named`), 돌려주기만 하는(`find_op`, `find_task`) 함수에는 엣지가 없음. 부르는 곳에서만 생김
- ninja의 `real_main`은 `options.tool->func`을 세 곳(1996, 2016, 2025줄)에서 부르고, 손으로 읽으면 곳마다 `when`이 다른 도구(2, 11, 4개)만 닿는다. 필드 단위 분석은 세 곳 모두 17개를 내지만 엣지는 (부르는 함수, 불리는 함수) 쌍이라 결과가 같음. CLI 커맨드(`ninja -t 도구`)는 C2-3의 몫

### 3.4 콜백 등록

`subscribe(Listener l) { listeners_.push_back(std::move(l)); }`와 `for (auto &l : listeners_) l(v);`는 매개변수 슬롯에서 필드 슬롯으로, 다시 범위 for 변수로 흐르는 3.1의 경우다. 담기만 하고 부르지 않는 컨테이너(`watchers_`)의 함수에는 엣지가 없음. 등록하는 함수(`run_callbacks`)에도 엣지가 없음. Rust의 axum 어댑터가 라우터에 등록한 핸들러 참조를 `call`에서 빼는 것(`Found::skip`)과 같다.

### 3.5 `std::function`과 `std::bind`

- `std::function` 필드(`Job::done_`), 매개변수(`apply_fn`의 `f`), 지역 변수는 슬롯. 부르는 곳은 `std::function::operator()`의 `CallExpr`이고 대상 객체 식이 출처
- `std::bind(scale, base_factor(), _1)`: `scale`은 값, `base_factor()`는 이 줄에서 부르는 직접 호출(C1 `call`). `std::bind(&Job::cancel, &job)`처럼 멤버 함수도 같음
- `bool`로 시험만 하는 것(`if (spare)`)은 부르는 것이 아님

### 3.6 스레드 시작(`spawn`)

- 찾기: 참조가 `std::thread`, `std::jthread`의 생성자인 `CallExpr`(libclang은 `CXXConstructExpr`도 `CallExpr`로 보임, 멤버 초기화 목록과 `t = std::thread(...)` 포함), `std::async`, `pthread_create`, 원소가 `std::thread`나 `std::jthread`인 컨테이너의 `emplace_back`, `emplace`
- 시작하는 함수: 첫 인자(`std::async`는 `std::launch` 인자 다음, `pthread_create`는 셋째)의 출처. 함수면 `spawn`, 슬롯이면 거기 모인 함수마다 `spawn`, `inferred`(`launch(std::function<void()> job)`의 `std::thread t(job)`). 람다면 본문의 호출이 모두 `spawn`
- Rust와 다른 점: Rust는 spawn 인자 범위의 참조를 모두 `spawn`으로 하지만 C++의 나머지 인자는 이 스레드에서 미리 계산된다. `std::thread t1(work, make_id())`의 `make_id`는 C1 `call`
- `std::launch::deferred`만 준 `std::async`는 `get()`에서 이 스레드가 부르므로 저장소 밖 함수에 넘긴 것과 같이 `call`. 정책 없는 `std::async`는 `spawn`(libstdc++ 13의 `<future>`는 `async` 비트가 있으면 새 스레드로 돎, 1801줄)
- 스레드가 아닌 것: `std::thread::hardware_concurrency()`, 인자 없는 `std::thread idle;`, 이름만 `spawn`인 저장소 함수(Rust는 이름으로 보지만 C++는 `std`와 `pthread`의 선언만 봄), `posix_spawn`(프로세스. Rust도 `process/` 경로를 뺌)
- `via`는 Rust처럼 넣지 않음. 엔진이 "별도 태스크"를 보임(RESULT-rust-14). 내부 트리거 커맨드는 만들지 않음(6장 질문 3)

### 3.7 `via` 이름

`dyn` 엣지마다 하나, 같은 쌍이 여러 곳이면 첫 곳의 것. 차례대로 처음 맞는 것.

1. 그 곳에 닿는 함수가 모두 같은 배열 변수 A의 초기화 식에서 처음 쓰였으면 `A 표`(`kOps 표`, `kTools 표`, `kTasks 표`. C의 `cpool_main`처럼 표에서 꺼내 큐를 거친 것도)
2. 아니면, 피호출 식(한 번만 대입된 지역 변수는 그 식으로 바꿔 봄)이 컨테이너 X의 원소를 읽으면 `X 콜백`(`EventBus::listeners_ 콜백`, `PosixEnv::background_work_queue_ 콜백`, `TPool_s::queue 콜백`, 호출 결과의 컨테이너면 함수 이름 `registry 콜백`)
3. 아니면 슬롯 이름. 필드는 `구조체::필드`, 변수와 매개변수는 이름. 뒤에 `std::function`과 bind 값이면 ` 콜백`, 함수 포인터면 ` 함수 포인터`(`g_logger 함수 포인터`, `Handler::on_event 함수 포인터`, `f 콜백`)

`chan`은 Rust처럼 `{T} 채널 ⇢`. T는 원소 타입을 이름공간과 템플릿 인자 없이 쓴 것(`Job`, `string`, `BackgroundWorkItem`, `TPool_job`).

### 3.8 큐와 조건 변수(`chan`)

Rust의 채널은 라이브러리 타입이라 이름으로 찾지만 C/C++의 큐는 저장소가 직접 만든다. 그래서 모양으로 찾는다.

- 조건 변수 슬롯: 타입이 `std::condition_variable`, `std::condition_variable_any`, `pthread_cond_t`인 변수나 필드, 또는 그런 필드를 갖고 `notify_*`/`wait*`만 부르는 메서드가 있는 저장소 클래스의 변수나 필드(leveldb `port::CondVar`). 깨우기는 `notify_one`, `notify_all`, `pthread_cond_signal`, `pthread_cond_broadcast`나 그 감싼 메서드(`Signal`, `SignalAll`), 기다리기는 `wait`, `wait_for`, `wait_until`, `pthread_cond_wait`, `pthread_cond_timedwait`나 감싼 메서드. lz4처럼 매크로(`LZ4F_cond_signal`) 안의 호출도 셈
- 큐 슬롯 X: 컨테이너나 배열 필드, 전역 변수. 넣기는 `push*`, `emplace*`, `insert`, 첨자나 X에서 얻은 포인터를 거친 대입(`ctx->queue[tail] = job`, `slot = &pool->ring[i]; slot->fn = fn`). 꺼내기는 `front`, `back`, `top`, `pop*`, 첨자 읽기
- 보내는 함수: 같은 함수에서 X에 넣고 조건 변수 C를 깨움. 받는 함수: C를 기다리고 X에서 꺼냄(직접, 또는 원소를 돌려주기만 하는 함수를 불러서. lz4 `LZ4F_pool_pop`). 둘의 (X, C)가 같으면 한 채널
- 올리기: 넣는 값이 모두 그 함수의 매개변수에서 바로 오면(전달만 하는 함수) 보내는 쪽을 그 함수를 부르는 함수로 올림(호출과 `dyn` 엣지를 거꾸로, 세 단계까지). 꺼낸 원소를 돌려주기만 하면(`return item`, 참조 매개변수에 씀) 받는 쪽을 부르는 함수로 올림. 그래서 `BlockingQueue<T>::push`와 `pop`이 아니라 `producer -> consumer`가 엣지가 됨. 받는 함수가 꺼낸 것을 스스로 처리하면(`Logger::run`, `PosixEnv::BackgroundThreadMain`, `TPool_thread`) 그대로
- 템플릿: 같은 정의가 여러 인스턴스이므로, 올린 쪽에서 부른 객체의 타입(`BlockingQueue<Job>`)의 템플릿 인자로 T를 정하고 T가 같은 것끼리만 이음. Rust는 T만 보지만 C/C++는 (X, T)를 보므로 원소 타입이 같아도 다른 큐(`Logger::lines_`와 `BlockingQueue<std::string>::items_`)는 잇지 않음
- 엣지: 보내는 함수마다, 받는 함수마다 `chan`, `conf: "inferred"`, `via: "{T} 채널 ⇢"`. 보내는 함수와 받는 함수가 같으면 없음(leveldb `DBImpl::Write`의 `writers_`)
- 채널이 아닌 것: 조건 변수 없이 잠근 컨테이너(`History`), 큐 없이 깃발만 기다리는 조건 변수(`Gate`, leveldb `background_work_finished_signal_`), 깨우기만 하고 넣지 않는 함수(`Logger::stop`, `cpool_stop`, lz4 `TPool_thread`의 `queuePushCond` 신호)

### 3.9 람다

람다는 함수가 아니고 본문의 호출은 감싼 함수의 것(PLAN-cpp, C1). C2는 종류만 바꾼다. 스레드에 넘긴 람다 본문의 호출은 `spawn`(`run_spawn -> heavy`, `run_chan -> read_names`). 등록하거나 `std::function`에 담은 람다는 C1 그대로 `call`이고, 부르는 쪽(`EventBus::publish`)에는 엣지가 없음.

### 3.10 한 쌍에 종류가 여럿일 때

데이터의 엣지는 (from, to) 쌍마다 하나다(Rust `lib.rs`가 `to`로 하나만 남기고, 대조 스크립트도 쌍으로 셈). Rust는 첫 곳의 종류를 남긴다. C/C++는 `call > dyn > spawn > chan` 차례로 하나를 남기자고 제안한다. 직접 호출이 있으면 촌수가 간접이 아니어야 하고, 같은 스레드의 호출이 다른 스레드 시작보다 가깝기 때문이다. 고정 사례는 겹치는 쌍이 없게 만들었다(`run_callbacks -> Job::cancel`은 bind로만 부르고 직접 부르지 않음).

## 4. 고정 사례 `fixtures/cpp-indirect`

C 정적 라이브러리 `ind_cpool`, C++ 정적 라이브러리 `ind_core`, 실행 파일 `indirect`. 파일 12개(정답 제외), 823줄. 표준 라이브러리와 pthread만 쓰고 흉내 라이브러리는 없음(이 묶음의 항목이 모두 표준이라 필요 없음). C++20(`std::jthread`).

| 파일 | 다루는 것 | 아닌 것(엣지가 없어야 함) |
|---|---|---|
| `src/fnptr.cpp` | 지역(`fp`), 구조체 필드(`Handler::on_event`), 전역(`g_logger`와 `set_logger`), 매개변수(`apply`), `std::sort`에 넘긴 함수 | 견주기만 함(`is_negate`), 다른 구조체의 같은 이름 필드(`Alarm::on_event`), `nullptr`만 담긴 `g_hook` |
| `src/tables.cpp` | 함수 포인터 배열 `kOps`, `{이름, 함수}` 표 `kNamed`와 반환값으로 꺼내기, 멤버 함수 포인터 표 `kTransitions`, 멤버 함수 포인터 지역 변수 | 이름 표 `kNames`, 함수 칸 견주기 `count_named`, 데이터 멤버 포인터 |
| `src/callbacks.cpp`, `include/ind/callbacks.hpp` | 컨테이너 등록(`EventBus`), `std::function` 필드와 매개변수, `std::bind`(함수, 멤버 함수) | 부르지 않는 컨테이너 `watchers_`, 시험만 하는 `std::function`, 등록한 람다 |
| `src/spawn.cpp` | `std::thread`, `std::jthread`와 람다, `std::async`, 멤버 함수, `vector<thread>::emplace_back`, `std::function` 매개변수로 스레드 시작 | 미리 계산하는 인자 `make_id()`, `deferred`, `hardware_concurrency`, 기본 생성, 이름이 `spawn`인 함수 |
| `src/chan.cpp`, `include/ind/queue.hpp` | 템플릿 큐 `BlockingQueue<T>`의 두 인스턴스, 클래스 안 큐와 자기 스레드(`Logger`) | 다른 원소 타입, 같은 원소 타입의 다른 큐, `History`, `Gate`, `Logger::stop` |
| `src/cpool.c`, `include/ind/cpool.h` | `pthread_create`, 고리 버퍼와 `pthread_cond`(C 채널), C의 `{이름, 함수}` 표를 큐로 넘김과 바로 부름 | `cpool_stop`의 broadcast, 표에서 돌려주기만 하는 `find_task` |

정답 `expected.json`(`complete: true`)

- 함수 84(모두 C1), 엣지 93: C1 call 51, C2 dyn 26, C2 spawn 10, C2 chan 4, C2 call 2. C2 엣지 42개 모두 `isite`(간접 호출 곳 31곳)와 `dyn`, `chan`에는 `via`와 `conf`
- `notEdges` 29, `notFunctions`(람다) 5, `indirect.sites`에 대상 없는 곳과 스레드가 아닌 곳 5, 커맨드 1(main), `api` 1(`cpool_demo`, C2-2 몫이라 적어만 둠)
- `run_spawn -> heavy`와 `run_chan -> read_names`는 C1 추출기가 람다 본문의 호출이라 `call`로 낸다. 쌍마다 하나라서 정답에는 C2 `spawn` 하나만 적음. `--stage C1` 대조에서는 이 둘을 세지 않고 "더 찾음"에도 넣지 않음

## 5. C1-2 정답(`fixtures/cpp-mini/expected.json`)에서 바꿀 것

A 단계는 이 파일을 고치지 않는다. B 단계에서 리드가 정해 주면 고친다.

- `dispatch -> cmd_count`, `cmd_sum`: 종류 `dyn` 그대로, `via`를 `kCommands`에서 `kCommands 표`로, `conf: "inferred"` 추가
- `dispatch -> cmd_help`: 같은 쌍의 C1 `call`(53줄)이 있으므로 3.10의 차례로 데이터에는 `call` 하나만 남음. C2 `dyn` 항목은 빼고 note로 옮김. 그대로 두면 `--stage all`에서 "종류 다름"으로 셈
- `run_all -> 시험 셋`: 종류 `dyn` 그대로, `via`를 `registry`에서 `registry 콜백`으로(범위 for가 `registry()`의 반환 컨테이너를 돎), `conf: "inferred"`
- `run_threads -> worker`, `compute_sum`: `spawn` 그대로
- 이름 없는 namespace 함수의 key: cpp-mini는 `@파일`을 붙이지 않았고(`mini::cmd::cmd_count(int, char **)`, `internal: true`) README와 ninja, leveldb 정답은 붙임. 대조는 위치로 맞추므로 결과는 같지만 한쪽으로 맞추면 좋음. 이 묶음은 README를 따름

## 6. 공개 저장소 정답

빌드한 번역 단위의 간접 호출 곳을 모두 적었다. 세 저장소 모두 30곳 이하라 뽑지 않았다. 찾은 법: C1-2의 `cxxscan` 출력에서 대상이 변수, 필드, 매개변수이거나 빈 `CallExpr`과 호출 자리가 아닌 저장소 함수 `DeclRefExpr`을 모으고, `grep`으로 `std::thread`, `pthread_create`, `std::async`, `condition_variable`, `pthread_cond`, `CondVar`, `std::function`을 찾았다. 곳마다 소스를 읽고 함수 값이 흘러가는 길을 손으로 따라 대상을 정했다. 정답은 각 JSON의 `indirect`(곳 목록)와 `edges`(`isite`가 있는 것, `stage: "C2"`), 새로 쓴 함수는 `functions`에 `stage: "C2"`, `by: "C2-1"`로 더했다(C1 함수 수는 그대로).

| 대상 | 곳 | 엣지가 있는 곳 | 엣지 | dyn | spawn | chan | call | 더한 함수 |
|---|---|---|---|---|---|---|---|---|
| lz4 | 17 | 9 | 27 | 17 | 2 | 8 | 0 | 26 |
| leveldb | 23 | 11 | 18 | 15 | 1 | 1 | 1 | 26 |
| ninja | 8 | 6 | 20 | 17 | 0 | 0 | 3 | 5 |

- lz4: 압축 함수 포인터(`CompressJobDesc::compress`, `LZ4F_makeBlock`의 `compress`, `searchIntoDict`), 두 스레드 풀(`programs/threadpool.c`의 `TPool`, `lib/lz4frame.c`의 `LZ4F_pool`)의 `pthread_create`, 고리 버퍼 큐, 작업 함수 포인터. `TPool_job` 채널은 전달만 하는 `TPool_submitJob_internal`과 `TPool_submitJob`을 거쳐 `lz4io.c`의 일곱 함수에서 `TPool_thread`로. 대상 없는 곳 6(`LZ4F_CustomMem`의 할당 함수, API 사용자가 넘김)
- leveldb: `Iterator::RegisterCleanup`의 정리 함수 넷, 캐시의 `deleter`(가상 `Cache::Insert`를 거침), `NewTwoLevelIterator`의 `block_function`, `ForEachOverlapping`의 `State::Match` 둘, `TableCache::Get`에서 `Table::InternalGet`으로 넘기는 `SaveValue`, `PosixEnv::Schedule`의 백그라운드 큐(`port::CondVar`가 감싼 조건 변수)와 스레드. 대상 없는 곳 10(C API의 사용자 함수 포인터 9, 부르는 곳이 빌드에 없는 `StartThread`), 채널이 아닌 곳 2(`DBImpl::Write`, `background_work_finished_signal_`)
- ninja: `kTools` 멤버 함수 포인터 표의 세 호출 곳(도구 17개), `std::transform`과 `std::find_if(std::mem_fn(...))`에 넘긴 함수 셋. 신호 처리기 둘은 C2-2 몫이라 엣지 없음. 빌드한 코드에 스레드와 조건 변수가 없음
- 함수 값 참조와의 대조: 스캐너가 본 "호출 자리가 아닌 저장소 함수 참조"의 함수(lz4 20, leveldb 17, ninja 21) 중 정답의 대상이 아닌 것은 신호 처리기 셋(lz4 `LZ4IO_mmapFaultHandler`, ninja `SetInterruptedFlag`, `SigChldHandler`)뿐

## 7. 대조 스크립트

`scripts/cpp-compare.mjs`에 함수 하나(`compareIndirect`)와 부르는 줄 하나를 더했다. 고른 단계에 `isite`, `via`, `conf`가 있는 정답 엣지가 있을 때만 "간접 엣지 (C2-1)" 표를 덧붙인다.

- 같은 쌍, 같은 종류의 데이터 엣지의 `via`와 `conf`가 정답과 다르면 "via 다름", "conf 다름"으로 세고 종료 코드 1
- `isite`마다 엣지를 모두 찾았는지, 일부만인지, 하나도 없는지
- 흉내 데이터(정답에서 만든 것, `<scratch>/wC2-1/tools/mock.py`)로 확인: 그대로면 `--stage all`에서 함수 84/84, 엣지 93/93, via와 conf 42/42, 곳 31/31, 종료 0. 엣지 하나를 빼고, 종류 하나, via 하나, conf 하나를 바꾸면 놓침 1, 종류 다름 1, via 다름 1, conf 다름 1, 곳 일부만 1과 없음 1, 종료 1
- C1-2의 흉내 데이터(`<scratch>/wC-2/sim-*.json`)로 고치기 전후를 견줌: cpp-mini, lz4, leveldb, ninja의 `--stage C1` 출력은 정답 key에 맞춘 함수 수 한 줄만 다름(lz4 56에서 82, leveldb 75에서 101, ninja 75에서 80. 더한 함수가 모두 데이터 함수에 맞음). cpp-mini `--stage all`은 새 표가 붙음(via가 있는 엣지 6, 데이터에 없음)

## 8. C1-1에 바라는 것

B 단계에서 `crates/atlas-cpp` 안에 모듈 `indirect.rs` 하나를 더하고 C1-1의 구조를 아래처럼 쓰려고 한다. 이름은 C1-1이 정한 것을 따른다.

1. 함수 찾기: USR로 함수 번호(`usr -> FnId`), (파일, 줄)로 함수 번호. 함수마다 USR, 정의 위치, 소속 타깃, 클래스 메서드면 클래스 USR. 템플릿 인스턴스의 USR을 정의의 USR로 바꾸는 것(C1-2 스캐너의 `base_template`)
2. 번역 단위 순회: 번역 단위마다 libclang 커서 트리를 한 번 돌 때 부르는 갈고리(visitor). C2-1은 그 순회에서 커서를 받아 슬롯, 담는 곳, 부르는 곳을 모음. 매크로 펼침 안의 커서도 받아야 함(lz4 `LZ4F_cond_wait`). 같은 함수가 여러 번역 단위에 나오면 C1-1이 하나로 합치는 규칙(처음 본 것)을 그대로 씀
3. 감싼 함수: 커서 위치에서 감싼 함수 번호(람다 안이면 람다를 감싼 함수, 파일 범위면 없음. 전역 표 초기화는 파일 범위)
4. 호출 목록: C1-1이 만든 `call`, `dyn` 엣지와 부른 곳(가상 호출의 대상 목록 포함). 보내는 쪽을 올릴 때 "이 함수를 부르는 함수"를 거꾸로 찾음
5. 엣지 더하기: (from, to, 종류, 곳, via, conf)를 넣는 길. 3.10의 차례로 쌍마다 하나를 남기는 것은 같은 곳에서 하면 좋음. C1-1이 람다 본문 호출로 낸 `call`을 `spawn`으로 바꿀 수 있어야 함
6. 보고서: `report`에 C/C++ 칸이 있으면 `indirectCalls`(곳), `unresolvedIndirect`(대상 없는 곳), `channels`를 더함

## 9. 리드에게 묻는 것

1. 한 쌍에 종류가 여럿일 때 `call > dyn > spawn > chan`으로 하나를 남겨도 되는지(3.10). 되면 cpp-mini의 `dispatch -> cmd_help` C2 항목을 뺌(5장)
2. cpp-mini의 `via` 글(`kCommands`, `registry`)을 이 문서의 규칙(`kCommands 표`, `registry 콜백`)으로 B 단계에서 고쳐도 되는지
3. 스레드의 시작 함수(`Logger::run`, `TPool_thread`, leveldb `BackgroundThreadMain`)를 "내부 트리거" 커맨드로 보일지. Rust는 타이머를 기다리는 spawn 루프만 `TIMER` 커맨드로 만든다. 이 묶음은 커맨드를 만들지 않는 쪽으로 정답을 씀
4. `chan`의 `via`를 Rust와 같은 `{T} 채널 ⇢`로 할지, C/C++에서는 `{T} 큐 ⇢`로 할지. 엔진의 "채널" 말과 맞추려고 앞의 것으로 씀
5. 저장소 밖 함수 중 받은 함수를 담아 두는 것(`atexit`, `pthread_atfork`, 외부 라이브러리의 등록 함수)을 `call`로 둘지 엣지 없음으로 둘지. 지금 규칙은 `std` 알고리즘과 `qsort`, `bsearch`만 `call`, 신호 처리기(`signal`, `sigaction`의 필드)는 C2-2에 넘기고 엣지 없음, 나머지 모르는 함수는 `call`
6. `watch/cpp/README.md`의 형식 표에 `isite`, `conf`, `indirect`를 더하는 것. 네 묶음이 같은 표를 고치면 충돌하므로 이 문서에만 적었음

## 10. 확인한 것

측정은 2026-11-26 14:30부터 14:53까지(UTC) 개발 VM(8코어, 메모리 31GB)에서 했고 다른 묶음이 같은 VM에서 빌드하던 때다.

| 확인 | 결과 |
|---|---|
| 고정 사례 빌드 | gcc 13(기본)과 clang 18(`CC=clang CXX=clang++`)에서 `cmake -G Ninja`와 ninja로 `-Wall -Wextra` 경고 0. 깨끗한 빌드 gcc 5.9초, clang 5.0초(configure 1.3초, 2.7초), 끝날 때 부하 평균 1분 값 7.6. 컴파일 명령 항목 7 |
| 고정 사례 실행 | 두 컴파일러 모두 `<build>/indirect`가 5520을 찍고 종료 0. 스레드가 있어 20번씩 돌렸고 모두 0 |
| 손으로 쓴 정답과 스캐너 | 이 worktree의 `watch/cpp/tools/cxxscan`을 `<scratch>/wC2-1/target`에 빌드해(`--locked --offline`) 고정 사례를 스캔. 함수 84개 위치가 모두 같음. 스캐너의 저장소 안 직접 호출 쌍과 C1 정답 51쌍이 같고, 다른 것은 C2 `spawn`으로 옮긴 람다 본문 호출 둘. 스캐너가 본 함수 값 참조 26쌍 중 16쌍은 정답 엣지(종류는 `dyn`, `spawn`, `call`), 10쌍은 엣지가 아님(그중 7쌍은 `notEdges`에 이유와 함께 적음) |
| 공개 저장소 정답 | 더한 함수 57개가 C1-2의 흉내 데이터 함수에 위치로 모두 맞음. 정답의 `dyn`, `spawn`, `call` 대상은 모두 스캐너가 본 함수 값 참조 안에 있음 |
| 대조 스크립트 | 7장 |
| 한국어 문서 | `slop_scan.py --info` WARN 0 |

## 11. 못 한 것

- 추출기 코드(B 단계)
- 공개 저장소의 정답은 빌드한 번역 단위만 봤다. leveldb와 ninja의 시험 코드, leveldb의 Windows 환경(`env_windows.cc`)과 벤치마크는 빌드하지 않아 없음
- lz4 `lib/lz4frame.c`는 컴파일 명령 셋 중 하나가 `LZ4F_MULTITHREAD` 없이 컴파일됨. 그 번역 단위의 `LZ4F_pool_submit`(1820줄)은 다른 정의라 C1-1이 어느 정의를 남기느냐에 따라 i4의 대상이 다르게 보일 수 있음
- 가상 함수를 가리키는 멤버 함수 포인터, `std::map`의 반복자로 꺼내는 콜백, 함수 포인터를 돌려주는 함수의 반환을 바로 부르는 `find_op(name)(a, b)` 꼴은 고정 사례에 없음
