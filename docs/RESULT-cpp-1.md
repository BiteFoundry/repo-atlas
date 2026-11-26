# C/C++ 1단계 결과 (C1)

C/C++ 저장소에서 `repo-atlas/1` 데이터를 만드는 첫 단계다. 세 묶음(C1-1, C1-2, C1-3)을 stackbite 작업자 셋이 나눠 만들었고, main에 합친 뒤 PLAN-cpp.md 3장의 "합친 뒤" 대조를 했다. 묶음별 자세한 내용은 `docs/result-cpp1/C1-1.md`, `C1-2.md`, `C1-3.md`에 있다.

## 1. 합친 것

| 묶음 | 커밋 | 내용 |
|---|---|---|
| C1-2 고정 사례와 실제 저장소 | 90ca19e | `fixtures/cpp-mini`(합성 CMake 사례, 손으로 쓴 정답), lz4, leveldb, ninja의 고정 커밋과 정답(`watch/cpp/`), 대조 스크립트 `scripts/cpp-compare.mjs` |
| C1-1 색인과 그래프 | 534d27f, 03874b6 | 새 crate `crates/atlas-cpp`(libclang 18, 파싱 프로세스 여러 개), `build`의 C/C++ 자동 판별과 `--lang`, `--compile-commands`, `atlas.toml`의 `[cpp]`, 고정 사례 `fixtures/cpp-core` |
| C1-3 화면과 형식 | 22414a4, 7bf6eac | 데이터의 선택 항목 `repo.lang`, C/C++ 데이터에서 "crate"를 "타깃"으로, C/C++ 코드 강조, 손으로 만든 C++ 데이터 고정 사례 `fixtures/cpp-synth`와 정답 파일, 화면 정답 |

합칠 때 충돌은 README의 고정 사례 표 한 곳이었고 두 줄을 모두 남겼다. C1-1과 C1-3이 서로 모르는 채로 만들어서, 합친 뒤 두 가지를 이었다.

- C1-1의 `repo_record`가 받기만 하던 언어 값을 `repo.lang`에 넣음. 그래서 C/C++ 데이터에 `"lang": "cpp"`가 들어가고 화면 말이 바뀜
- C1-3이 `Repo`에 필드를 더해서 C1-1이 새로 쓴 `Repo` 리터럴 두 곳(`atlas-cli` main.rs, `atlas-cpp` tests/core.rs)에 `lang: None`을 넣음

C1-1에는 scip-clang 사용 승인을 전하지 못했다. 작업자가 쉬지 않고 일하는 동안 stackbite의 `send`가 메시지를 넣지 못했기 때문이다. C1-1은 계획대로 libclang만 썼다.

## 2. 합친 뒤 대조

C1-1 실행 파일(합친 main, `lang` 연결 뒤)로 C1-2의 고정 사례와 공개 저장소 셋을 만들고 `scripts/cpp-compare.mjs`로 대조했다. 진입점은 `main`만, 공개 저장소는 호출 표본 30곳이다.

| 대상 | 함수 | 엣지 | 호출 표본(곳) | 커맨드 | 걸린 시간 | 최대 RSS |
|---|---|---|---|---|---|---|
| cpp-mini | 48/48 | 51/51 (call 45, dyn 6), 더 찾음 0 | 해당 없음 | 2/2 | 1.43초 | 110.7MB |
| lz4 | 56/56 | 28/28 | 28/28 | 1/1 | 0.27초 | 79.1MB |
| leveldb | 75/75 | 42/48 | 25/30 (5곳은 일부만) | 1/1 | 4.42초 | 114.6MB |
| ninja | 74/75 | 30/31 | 28/29 | 1/1 | 7.49초 | 142.5MB |

시간은 C2 작업자 넷이 돌던 때 쟀고 부하는 1분 평균 5.0이었다. 공개 저장소는 C1-2가 만든 `compile_commands.json`을 그대로 썼다. 네 데이터 모두 `validate`를 통과했다.

lz4 표본은 30곳이지만 2곳이 매크로 본문 안 호출(C3)이라 C1 대조에서는 28곳이다. ninja도 매크로 본문 1곳을 빼서 29곳이다.

틀린 것은 셋이다.

- leveldb에서 `EnvWrapper`가 `target_->`로 부르는 가상 호출 4곳의 dyn 엣지가 빠짐. 정답은 저장소 안의 정의마다 dyn이고, 여기에는 `EnvWrapper` 자기 메서드도 들어감
- leveldb에서 가상 함수를 한정 없이 부르는 곳 2곳(`Env::DeleteFile` 안의 `RemoveFile`, `EnvWrapper::NewAppendableFile` 안의 호출)이 dyn이 아니라 call로 나옴
- ninja의 자유 함수 `operator==(const StringPiece &, const StringPiece &)`를 함수로 잡지 못해서 그것을 부르는 엣지 하나도 없음

데이터에서 정답에 없는 함수는 lz4 524개, leveldb 782개, ninja 666개다. 공개 저장소 정답은 표본이라 이 수는 틀림을 뜻하지 않는다.

## 3. Rust 데이터

| 확인 | 결과 |
|---|---|
| `scripts/check.sh` | C1-2, C1-1, C1-3을 합칠 때마다 PASS |
| `scripts/check-desktop.sh` | PASS |
| uv, qdrant 데이터와 보고서 | `lang` 연결 전후 실행 파일이 바이트 단위로 같음. uv 정답 90/90, qdrant 224/224 |
| 고정 사례 정답 파일, 터미널 화면 파일 | 바뀐 파일 0 (C1-3이 확인) |
| 웹 화면 대조(base14) | strata, synth-small, extract-mini, extract-svc, statechart-strata 모두 차이 0 (C1-3이 확인) |

C1-1은 d847afb 기준 실행 파일과 비교해 uv, qdrant, mdBook, 감시 넷의 데이터와 보고서가 같다고 보고했다. C1-3도 자기 실행 파일로 같은 비교를 했다.

## 4. 화면에서 본 것

ninja 데이터를 묶어 Chromium(1440x900)으로 열었다. 화면에 "crate"는 0번 나오고 코드 보기는 C++로 표시된다. 커맨드는 `BIN src` 하나로 나온다. 공개 저장소에서 C1-2가 미리 만든 `compile_commands.json`을 쓰면 CMake File API 응답이 없어서 타깃이 맨 위 폴더 이름(`src`)이 된다. 저장소에 `compile_commands.json`이 없어 repo-atlas가 직접 configure하면 CMake 타깃 이름이 나온다(C1-1 시험이 확인).

## 5. 남은 것

- C2: 간접 엣지(C2-1), 시험과 공개 API(C2-2), CLI(C2-3), HTTP와 gRPC(C2-4). Paseo 작업자 넷이 고정 사례와 정답부터 만들고 있음
- C1에서 넘어온 것: leveldb의 가상 호출 6곳, ninja의 자유 `operator==`, 이미 있는 `compile_commands.json`을 쓸 때의 타깃 이름(빌드 폴더의 File API 응답을 읽거나 configure를 따로 하기)
- C3: 템플릿 안의 의존 호출, 매크로 본문 안의 호출, 소멸자 엣지, 히스토리와 `diff`(지금은 `cargo nextest`를 출력함), 큰 저장소 속도
