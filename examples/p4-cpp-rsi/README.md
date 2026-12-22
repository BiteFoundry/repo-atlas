# Git과 CMake 없이 두 라운드의 C++ RSI 검증하기

`compute.cc`는 입력 n에 대해 검사값 6, 1부터 n까지의 합, 각 항에 자신을 곱한 제곱합을 출력한다. 두 합은 각각 반복 덧셈을 사용한다. `tools/demo-agent.sh`는 프롬프트 첫 줄의 함수 ID에 따라 한 함수만 고친다. 외부 모델과 P4 계정은 필요 없다.

## Linux 또는 WSL2에서 실행

같은 버전의 `atlas-harness`와 `repo-atlas`를 PATH에 두고 libclang과 내장 헤더, g++, Python 3, bubblewrap, POSIX sh, GNU sed, patch, sha256sum을 준비한다. 사용자 네임스페이스와 네트워크 격리가 허용되어야 한다. 소스에서 빌드한다면 저장소 루트에서 먼저 실행한다.

```sh
cargo build --locked -p atlas-cli -p atlas-harness
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH"
```

저장소 루트에서 새 작업 사본과 패치 검증용 S0 사본을 만든다. `prepared_dir = "."`이므로 상태와 검증용 사본을 모두 입력 트리 밖에 둔다. `product`는 분석 루트이고 그 부모가 패치 적용 루트다.

```sh
demo=$(mktemp -d)
cp -R examples/p4-cpp-rsi "$demo/project"
cp -R "$demo/project" "$demo/replay"
cd "$demo/project"
atlas-harness plan product --config atlas-rsi.toml --format json
atlas-harness plan product --config atlas-rsi.toml --full
atlas-harness run product --config atlas-rsi.toml --corpus tools/corpus \
  --agent-cmd 'sh tools/demo-agent.sh'
atlas-harness report ../rsi-state --format md
atlas-harness report ../rsi-state --format json
```

## 기각과 승격 확인

`p4Verified=false`가 정상이다. 각 후보는 g++로 빌드한다. `train`과 holdout인 `validation`에서 stdout을 비교하고 A/B 경과 시간을 측정한다. 출력 비교를 통과한 후보는 성능 기준과 이름별 JSON 테스트, 그래프 검사도 통과해야 한다. 두 입력은 설명용으로 공개되어 있다. 비공개 평가에는 별도 외부 corpus를 쓴다.

| 라운드 | 대상 | 기대 결과 |
|---|---|---|
| 1 | `core::check_guard` | 검사값을 7로 바꿔 출력 비교에서 `reject`. 이름별 테스트보다 먼저 기각된다. |
| 1 | `core::prefix_sum` | 등차수열 공식 n(n+1)/2로 바꿔 `commit` → s1 |
| 2 | `core::check_guard` | 부모 s1에서 같은 오답을 다시 기각 |
| 2 | `core::weighted_sum` | 제곱합 공식 n(n+1)(2n+1)/6으로 바꿔 `commit` → s2 |

작은 입력(0, 1)은 기존 보조 함수를 호출해 호출 관계를 유지한다. 두 공식은 O(1)이고, 첫 번째 합의 반복문이 사라지면 두 번째 합이 다음 라운드의 후보에 들어온다. Markdown 보고서의 `Final verification passed`와 JSON 기록을 확인한다.

```sh
python3 - <<'PY'
import json
with open("../rsi-state/export/report.json") as src:
    report = json.load(src)
events = [(r["round"], r["candidate"]["id"], r["outcome"])
          for r in report["rows"] if "candidate" in r]
print(events)
assert events == [(1, "core::check_guard", "reject"), (1, "core::prefix_sum", "commit"),
                  (2, "core::check_guard", "reject"), (2, "core::weighted_sum", "commit")]
assert report["chain"] == ["s0", "s1", "s2"] and report["finalVerify"]["passed"]
PY
```

## 누적 패치를 S0 사본에 재적용

같은 셸에서 실행한다. `changes.json`의 `beforeSha256`으로 S0를 확인하고 `accepted.patch`를 한 번 적용한다. 두 번째 해시가 `afterSha256`과 일치하면 s2와 같은 파일을 얻었다.

```sh
(
  set -eu
  cd "$demo/replay"
  export_dir=../rsi-state/export
  cat "$export_dir/changes.json" "$export_dir/accepted.patch"
  check_hash() {
    python3 - "$export_dir/changes.json" "$1" <<'PY' | sha256sum -c -
import json, sys
with open(sys.argv[1]) as src:
    for row in json.load(src):
        print(row[sys.argv[2]], row["path"], sep="  ")
PY
  }
  check_hash beforeSha256
  patch -p1 --dry-run < "$export_dir/accepted.patch"
  patch -p1 < "$export_dir/accepted.patch"
  check_hash afterSha256
)
```

시간은 시스템 부하와 컴파일러에 따라 달라진다. 승격이 없으면 패치가 비므로 보고서의 `reason`을 확인한다. TU 검사 실패 시 `../rsi-state/runs/*/private/work-host/s0/build-report.json`의 `errors`를 확인한다. WSL2에서 libclang이 `stddef.h`를 찾지 못하면 `export CPLUS_INCLUDE_PATH="$(g++ -print-file-name=include)"`로 GCC 헤더 경로를 지정하고 새 사본에서 다시 실행한다.

중단되면 같은 run 명령에 `--resume`을 추가한다. 새 실험은 새 임시 디렉터리에서 시작한다. `have` 전환과 측정기 계약은 [P4 RSI 가이드](../../docs/P4-RSI-GUIDE.md)를 참고한다.
