# Git과 CMake 없이 C++ RSI 실행하기

`compute(n)`은 1부터 n까지 각 수의 삼각수를 더한다. 예제 에이전트는 매번 반복문으로 삼각수를 구하는 `prefix`를 같은 결과의 등차수열 공식으로 바꾼다. 실제 g++ 빌드, 이름별 테스트, 두 입력의 표준 출력 비교와 경과 시간 측정을 수행한다. 외부 모델과 P4 계정은 필요 없다.

## Linux 또는 WSL2

Rust 툴체인, libclang, g++, Python 3, bubblewrap, sed와 patch를 준비한다. 사용자 네임스페이스와 네트워크 격리가 허용된 환경에서 저장소 루트부터 실행한다. 예제와 실행 상태를 서로 다른 디렉터리에 두기 위해 임시 경로에 복사한다.

```sh
cargo build --locked -p atlas-cli -p atlas-harness
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH"
demo=$(mktemp -d)
cp -R examples/p4-cpp-rsi "$demo/project"
cd "$demo/project"
atlas-harness plan product --config atlas-rsi.toml --format json
atlas-harness plan product --config atlas-rsi.toml --full
atlas-harness run product --config atlas-rsi.toml --corpus tools/corpus \
  --agent-cmd 'sed -i "s/for (int j = 1; j <= n; ++j) sum += j;/sum = 1LL * n * (n + 1) \/ 2;/" product/core/compute.cc'
atlas-harness report ../rsi-state --format md
atlas-harness report ../rsi-state --format json
cat ../rsi-state/export/changes.json
cat ../rsi-state/export/accepted.patch
patch -p1 --dry-run < ../rsi-state/export/accepted.patch
```

`prepared_dir = "."` 기준으로 복사하므로 `product`가 분석 루트이고 그 부모가 패치 적용 루트다. `p4Verified=false`가 정상이다. `commit` 행과 `Final verification passed`를 확인한다. 실제 시간은 시스템 부하와 컴파일러 최적화에 따라 달라진다. 승자가 없으면 패치가 비고 보고서의 `reason`에 기각 사유가 남는다. 입력은 설명용으로 공개되어 있다. 비공개 평가에는 별도 외부 corpus를 쓴다.

중단되면 같은 run 명령에 `--resume`을 추가한다. 새 실험은 새 임시 디렉터리에서 시작한다. `have` 전환, Windows 사용자 정의 샌드박스, 측정기 계약은 [P4 RSI 가이드](../../docs/P4-RSI-GUIDE.md)를 참고한다.
