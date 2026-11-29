# RTT 변경 영향 분석의 인과 검증과 수정 결과

## 실험 기준

StackBite의 대화형 `agy` 세션 세 개를 Gemini 4 Neon High로 실행했다. 테스트 의존성·히스토리, 암시적 호출, 인자·드라이버 경로를 별도 worktree에서 수정한 뒤 공통 추출기와 영향 분석 엔진에서 통합했다. [의존성 작업 기록](../../rtt-causal-fix-results-2026-11-30/deps.md) · [암시적 호출 작업 기록](../../rtt-causal-fix-results-2026-11-30/implicit.md) · [실행 경로 작업 기록](../../rtt-causal-fix-results-2026-11-30/routes.md)

RTT 커밋 `bb079a633703e45bee5aeedd0efa9ae8db3bf300`과 repo-atlas `c53cc4b`를 기준으로 잡았다. 격리된 RTT 복제본에서 변경 직전과 직후에 같은 이름의 Cargo 테스트를 실행했다. 일곱 테스트 모두 직전에 통과하고 직후에 실패했다. 기존 CLI는 여섯 변경에서 865개 중 0개를, 필드 기본값 실험에서는 대조용 테스트 두 개를 더한 867개 중 0개를 선택했다. [개별 Cargo 실행 기록](../../rtt-causal-fix-results-2026-11-30/cargo-acceptance.json) · [기존 CLI 결과](../../rtt-causal-fix-results-2026-11-30/before-acceptance.json)

같은 소스와 커밋별 SCIP로 두 수정군을 독립 적용했다. 비함수·헬퍼 의존성 수정으로 처음 네 건이 복구됐다. 암시적 포맷터·Serde 콜백 수정으로 마지막 세 건이 복구됐다. 두 수정군을 합쳤을 때 일곱 실패 테스트가 모두 선택됐고, 각 행에 미리 지정한 무관한 테스트는 모두 제외됐다. [의존성 수정 단독](../../rtt-causal-fix-results-2026-11-30/stage-a-acceptance.json) · [암시적 호출 수정 단독](../../rtt-causal-fix-results-2026-11-30/stage-b-acceptance.json) · [두 수정군 통합 측정](../../rtt-causal-fix-results-2026-11-30/integrated-ab-acceptance.json)

| 변경 커밋 | 실제 실패의 원인 | 영향 분석에서 복원한 근거 | 두 수정군 통합 후 선택 수 |
|---|---|---|---:|
| `152aeef` | 저장된 자막 필드 이름 변경 | `TranscriptLine`의 Serde 타입 지문 | 127 |
| `02fe245` | JSONL 파서가 오류 줄 번호를 한 줄 늦게 보고 | 테스트 전용 crate의 `parse_jsonl` 본문 | 3 |
| `0e99b13` | 기본 자막 표시 전략 변경 | `DEFAULT_REVEAL_STRATEGY` 상수 지문 | 1 |
| `5855368` | 노트 제목·본문 분리 헬퍼 출력 변경 | 통합 테스트 파일의 `extract_obsidian_heading_and_body` 본문 | 2 |
| `699c3ae` | 비밀값 마스킹 출력 변경 | 포맷 인자에서 수동 `SettingsCommand::fmt`까지의 호출 | 2 |
| `8658982` | 리뷰 명령의 포맷 출력 변경 | 인덱싱한 값에서 같은 수동 포맷터까지의 호출 | 2 |
| `744602d` | JSON에서 생략된 리뷰 필드의 기본값 변경 | 필드의 `default_notes_review` 콜백 | 3 |

`TranscriptLine`은 타입 단위로 추적하므로 127개가 전부 실패한다고 해석할 수 없다. 필드 기본값 실험에서는 필드를 명시한 대조 테스트도 정적 후보에 포함됐다. 런타임 계측에서 그 대조 테스트의 콜백 호출은 0회였다. [필드 기본값 실제 실행](../../rtt-residual-rca-evidence-2026-11-30/causal-audit/field-default-results.json)

## 과거 커밋과 동명 테스트

A→B 사이에 바뀐 함수를 호출하던 테스트가 C에서 호출 대상을 바꾼 경우를 검증했다. A→B 비교의 테스트와 선택 이유는 C를 추가한 뒤에도 같았다. B→C에서는 새로 생긴 다른 패키지의 테스트 두 개가 선택됐다. 서로 다른 통합 타깃 두 개에 같은 이름의 테스트를 두고 한쪽 함수를 변경한 사례도 만들었다. 이 사례의 실행 명령은 패키지, 타깃 종류와 바이너리 이름까지 한정한다. [커밋별 비교](../../rtt-causal-fix-results-2026-11-30/history-results.json) · [실제 nextest 목록](../../rtt-causal-fix-results-2026-11-30/identity-nextest.json)

신규 히스토리는 전체 Git SHA를 저장한다. 전체 SHA와 유일한 접두사는 같은 테스트를 선택한다. 모호한 접두사와 없는 커밋은 오류를 반환한다. 축약 SHA만 저장된 구버전 파일은 저장된 약어로 조회할 수 있고, 나머지 자릿수를 확인할 수 없는 전체 SHA 조회에는 원인을 표시한다. [SHA 조회 실험](../../rtt-causal-fix-results-2026-11-30/sha-lookup.json)

## 최종 배포 빌드의 재색인

SCIP 캐시를 끄고 Windows에서 rust-analyzer 1.99.1을 다시 실행했다. RTT 변경 히스토리 8개 스냅샷, 기본값 히스토리 2개, 경로 히스토리 6개를 각각 재생성했다. 세 출력 파일 모두 같은 커밋의 SCIP를 재사용한 통제 실험과 바이트 단위까지 일치했다. [캐시 비활성화와 SHA-256 대조](../../rtt-causal-fix-results-2026-11-30/cold-reindex.json)

세 수정군과 Windows C++ 수정을 통합하고 뷰어의 WebAssembly를 다시 빌드했다. 최종 Windows 실행 파일로 일곱 RTT 변경을 다시 색인했을 때 위 표의 선택 수가 그대로 재현됐다. 지정한 실패 테스트의 누락은 0건, 일곱 음성 대조의 잘못된 선택도 0건이다. [최종 선택 이름과 이유](../../rtt-causal-fix-results-2026-11-30/after-acceptance.json)

같은 실행 파일로 독립적인 함수 본문 변경 다섯 건을 비교했다. 아래 수는 각 변경으로 선택된 전체 테스트 수다. 미리 지정해 둔 필수·제외 테스트가 다섯 경우 모두 기대와 일치했다. [경로별 양성·음성 대조](../../rtt-causal-fix-results-2026-11-30/after-routes.json) · [추가·제외된 테스트 전체 이름과 선택 이유](../../rtt-causal-fix-results-2026-11-30/selection-deltas.json)

| 단독으로 바꾼 함수 | 기존 → 최종 | 확인한 동작 |
|---|---:|---|
| 자막 루프 | 33 → 28 | 자막 처리를 실행하는 조립 테스트를 유지했고 `--version` 테스트는 제외했다. |
| CLI 파서 | 15 → 15 | 버전을 출력하기 전에도 인자를 파싱하므로 `--version` 테스트는 선택됐다. |
| Inline 드라이버의 `spawn` | 104 → 69 | Inline 대조를 선택했고 Manual·Thread 대조는 제외했다. |
| Manual 드라이버의 `spawn` | 104 → 34 | Manual 대조를 선택했고 Inline·Thread 대조는 제외했다. |
| Thread 드라이버의 `spawn` | 38 → 33 | 실제 조립 경로의 Thread 대조를 유지했고 두 다른 드라이버 대조는 제외했다. |

별도 정상 대조인 `Config::default` 변경은 431개에서 428개로 줄었다. 빠진 세 개는 버전 출력, 도움말 출력, 키 목록 출력 테스트다. RTT의 `main`은 세 옵션을 처리한 뒤 런타임 조립 전에 반환한다. 동적으로 만든 인자나 타입을 특정할 수 없는 드라이버는 여러 경로의 후보로 남을 수 있다.

래퍼 독립 예제에서는 실제 호출되는 `Option<Inner>::clone`과 `Box<Inner>::default`를 내부의 수동 구현에 연결했다. `Arc` 복제와 빈 `Option`·`Vec` 기본값에서는 내부 구현으로의 엣지가 0개였다. 원본 RTT에서 SCIP가 정의를 제공하지 않은 250건은 derive 분석으로 설명됐다. 심볼이 없는 한 건은 Windows에서 비활성인 `#[cfg(not(windows))]` 분기다. 대상 플랫폼 정보가 없는 외부 SCIP로만 분석할 때는 그 한 건을 미확인으로 표시한다. [래퍼 엣지와 진단](../../rtt-causal-fix-results-2026-11-30/wrapper-results.json) · [Windows 색인 보고서](../../rtt-causal-fix-results-2026-11-30/RTT-auto-report.json) · [외부 SCIP 보고서](../../rtt-causal-fix-results-2026-11-30/RTT-report.json)

## 호환성과 C++

구버전 JSON을 신규 CLI에 이어 붙일 때 마지막 기존 커밋을 재색인해 이전 테스트를 현재 식별자와 대조했다. 기존 A→B는 같은 테스트 하나와 이유를 유지했고, 혼합 히스토리 B→C도 처음부터 새로 색인한 것과 같은 신규 테스트 두 개를 선택했다. 이전 자료에 타깃 정보가 없고 같은 패키지의 동명 테스트가 진입점까지 같다면 이전 신원을 확정할 수 없다. [구버전 append 비교](../../rtt-causal-fix-results-2026-11-30/legacy-append.json)

새 뷰어로 구버전 packed 파일 두 개와 각 원본 JSON의 명령별 함수 도달 여부를 파일당 7,254쌍 대조했다. 새 packed 히스토리에서도 비교 시점에 삭제됐던 타깃의 테스트·진입점과 다섯 드라이버·CLI 변경의 테스트 목록 및 실행 명령을 확인했다. [packed/JSON 대조 결과](../../rtt-causal-fix-results-2026-11-30/packed-compat.json)

Windows와 WSL의 컴파일 데이터베이스 실험에서 `command`, `arguments`, 응답 파일 등 Windows 입력 8종과 WSL 입력 6종이 모두 함수 두 개와 호출 한 건을 복원했다. 실제 Ninja와 Unix Makefiles가 생성한 입력은 생성 파일이 없을 때 정규화된 파일명으로 실패를 기록했고 파일이 생기면 정상 추출했다. 유효한 다른 번역 단위가 남은 경우 CLI는 부분 결과를 기록한다. 구조 검증 통과 여부와 번역 단위의 실패 목록은 따로 확인해야 한다. [Windows 공개 CLI](../../rtt-causal-fix-results-2026-11-30/win-cli-results.json) · [WSL 공개 CLI](../../rtt-causal-fix-results-2026-11-30/wsl-cli-results.json) · [실제 CMake 생성 결과](../../rtt-causal-fix-results-2026-11-30/real-cmake-results.json)

## 실행 환경과 비용

- WSL의 `scripts/check.sh`가 통과했다. Rust 테스트 283개와 포맷·Clippy, 임베디드 뷰어 재빌드, golden 비교를 포함한다. [WSL 로그](../../rtt-causal-fix-results-2026-11-30/wsl-final.log)
- Windows 기본 MSVC 환경에서는 278개가 통과하고 5개가 실패했다. 네 C++ 실험 프로젝트가 `getopt.h`, `pthread.h`, `cxxabi.h`, POSIX 시그널 API 등을 사용한다. Windows에서 같은 실행 환경에 실제 Linux SDK 헤더와 대상 트리플을 명시해 이 프로젝트들을 분석하면 workspace 전체 **283/283**이 통과했다. [환경별 집계](../../rtt-causal-fix-results-2026-11-30/suite-results.json) · [Windows 기본 환경](../../rtt-causal-fix-results-2026-11-30/windows-native-confirmed.log) · [Windows 교차 타깃](../../rtt-causal-fix-results-2026-11-30/windows-cross-final.log)
- 고정 원본 RTT와 동일한 SCIP에서 워밍업 후 다섯 번 측정한 중앙값이다. `build --scip`은 SCIP를 읽어 atlas를 만드는 시간이고, `diff`는 별도 프로세스가 8개 스냅샷의 JSON을 열어 첫 변경을 비교하는 시간이다. [반복 측정값](../../rtt-causal-fix-results-2026-11-30/benchmark.json)

| 지표 | 기존 | 최종 |
|---|---:|---:|
| 원본 RTT 추출 | 1.062초 | 1.249초 |
| 첫 변경의 CLI diff | 27.63ms | 86.46ms |
| 원본 RTT JSON | 4,147,361바이트 | 7,270,886바이트 |
| 변경 7개를 포함한 히스토리 JSON | 4,154,926바이트 | 11,994,186바이트 |

테스트별 의존성과 커밋별 이력을 보관하면서 JSON 크기와 조회 시간이 늘었다. 이 실험에서 판정할 수 있는 범위는 고정된 RTT 리비전, 지정한 변경, 실제로 확인한 대조군이다.

[원본 RTT 오프라인 뷰어](../../rtt-causal-fix-results-2026-11-30/RTT.html) · [Windows 배포 실행 파일](../../rtt-causal-fix-results-2026-11-30/repo-atlas.exe) · [배포 파일 SHA-256](../../rtt-causal-fix-results-2026-11-30/final-sha256.json)
