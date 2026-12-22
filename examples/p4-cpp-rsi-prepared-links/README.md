# client 외부의 공유 헤더만 복사하는 prepared 예제

`prepare-baseline.sh`는 Linux에서 예제 client의 링크 두 개를 만든다. Windows에서 체크아웃한 사본도 WSL2의 임시 디렉터리로 복사해 실행할 수 있다. 실제 client에서는 이 링크 생성 단계가 필요 없다.

```text
client-sample/
  product/core/main.cc
  product/inc/shared_const.h -> ../../shared/inc/math_const.h
  shared -> ../external-shared-tree
external-shared-tree/
  inc/math_const.h
  unused/huge_unused.h
```

첫 링크는 상대경로지만 중간 디렉터리 링크 `shared`를 지나 client 밖으로 나간다. 이 트리를 그대로 S0로 사용하지 않는다. 스크립트가 공유 트리에서 필요한 `inc/math_const.h`만 복사하고 `chmod a-w`를 적용한다. `huge_unused.h`는 대용량 의존성을 대신하는 작은 파일이다.

```text
prepared/
  compile_commands.json
  product/core/main.cc
  product/inc/shared_const.h -> ../../external_shared/inc/math_const.h
  external_shared/inc/math_const.h
prepared-manifest.json
```

`external_inputs = ["external_shared"]`는 `prepared/` 기준이다. 설정의 `compile_commands = "prepared/compile_commands.json"`은 명령 실행 디렉터리 기준이다. CDB 안의 가상 경로 `/prepared`는 `path_map`으로 각 사본의 `{workspace}`에 매핑한다. 입력 트리 밖의 manifest에는 일반 파일 세 개의 상대경로와 SHA-256, 링크 이름과 대상 문자열을 따로 기록한다.

## Linux 또는 WSL2에서 실행

같은 버전의 `atlas-harness`와 `repo-atlas`를 PATH에 두고 libclang, g++, Python 3, bubblewrap과 사용자 네임스페이스를 준비한다. [빌드 방법](../p4-cpp-rsi/README.md)을 참고한다. 저장소 루트에서 시작한다. 스크립트는 기존 `prepared/`를 덮어쓰지 않으므로 재실행할 때도 새 사본을 만든다.

```sh
demo=$(mktemp -d)
cp -R examples/p4-cpp-rsi-prepared-links "$demo/project"
cd "$demo/project"
sh prepare-baseline.sh
cat prepared-manifest.json
readlink prepared/product/inc/shared_const.h
test ! -e prepared/external_shared/unused
atlas-harness plan prepared/product --config atlas-rsi.toml --full --format json
atlas-harness run prepared/product --config atlas-rsi.toml --agent-cmd 'exit 1'
atlas-harness report rsi-state --format md
cat rsi-state/runs/*/private/baseline/tests.json
cat rsi-state/runs/*/private/snapshots/s0/cdb/compile_commands.json
```

`plan`에서 `p4Verified=false`, `baseline.symlinks`와 `baseline.files`를 확인한다. `max_rounds = 0`이므로 S0만 빌드·검사하고 에이전트는 호출하지 않는다. `shared-constant`가 `pass`이고 변환된 CDB의 `directory`, `file`, `-I`가 모두 S0의 `src` 아래를 가리켜야 한다. 이 예제에는 최적화나 성능 측정이 없다. 두 라운드 실행은 [C++ RSI 예제](../p4-cpp-rsi/README.md), 링크 진단과 격리 경계는 [운영 가이드 §2.1–2.2](../../docs/P4-RSI-GUIDE.md)를 참고한다.
