# 자기 구조도에서 발견한 결함과 구조 개선 결과

2026-11-30에 감사한 소스는 `bcd61c3`의 작업 트리에 커밋 전 MIR 변경을 포함한다. 당시 입력을 별도 로컬 체크아웃에 보존했다. 추출 규칙의 효과는 그 고정 소스를 변경 전후 도구로 분석해 비교하고, 개발 중인 도구 자체의 구조도는 현재 작업 트리를 다시 색인해 얻었다. [작업계획](PLAN-self-atlas-structural-debt.md) · [입력 해시 목록](../../self-atlas-tech-debt-2026-11-30/snapshot-input.json)

## 호출 조건과 워커 경로

같은 두 함수 사이에 여러 호출 지점이 있을 때 공통으로 확인되는 가장 안쪽 조건만 표시한다. 축약 표시가 같은 긴 조건도 원문이 다르면 구별한다. 고정 입력의 함수 1,918개와 기존 엣지 4,370개를 순서대로 대조했다. 271쌍에서 공통으로 볼 수 없던 조건이 사라졌다. 예를 들어 `rustc_for_ra → output`을 특정 명령 형식에서만 실행하는 것으로 표시하던 문제가 해소됐다. [조건별 전후 비교](../../structural-work-2026-11-30/condition-evidence/ab-diff.json)

공개 `repo-atlas build`에서 `atlas_cpp::run_worker`를 거쳐 `atlas_cpp::worker_lines`에 도달한다. 마지막 엣지는 `kind=spawn`, `conf=inferred`다. 추출기는 변경되지 않은 자기 실행 파일 경로, 리터럴 서브커맨드를 반환하는 팩터리, 크레이트 사이의 실제 전달, 표준 라이브러리 실행 호출과 같은 바이너리의 등록된 처리 함수를 확인한다. 고정 입력에 추가된 엣지는 이 한 쌍이다. [고정 입력의 구조도](../../structural-work-2026-11-30/final/fixed/map.html) · [빌드 보고서](../../structural-work-2026-11-30/final/fixed/report.json) · [명령에서 워커까지의 경로](../../structural-work-2026-11-30/final/worker-routes.json)

소형 예제에서 실제 팩터리를 전달하고 실행하면 한 쌍을 찾았다. 실행하지 않은 명령, 같은 인자를 받는 다른 프로그램, 전달하지 않은 팩터리, 서로 다른 호출의 반환값, 동적 선행 인자, 실행 전 바뀐 파일 경로 등을 포함한 음성 대조 10개에서는 워커 엣지 0건이었다. 분석기가 증명할 수 없는 함수 반환을 거치는 팩터리는 생략한다. [기본 대조군](../../structural-work-2026-11-30/worker-controls.json) · [추가 반례](../../structural-work-2026-11-30/extra-controls/results.json)

캐시 없는 C 번역 단위 2개에서 동일한 실행 파일을 쓰는 자식 PID를 관측했다. `--jobs 1`은 0개, `--jobs 2`는 2개였고 두 빌드 모두 성공했다. 지도에 표시하는 `spawn`은 병렬 설정에서 가능한 경로다. [실행 기록](../../structural-work-2026-11-30/final/live-worker/worker-observation.json)

## 작업 트리 관리와 호출 수집

Rust와 C++ 히스토리 빌드가 `atlas_extract::git::Worktree`를 공유한다. 두 호출자는 각자의 경로 이름과 캐시 정책을 담당하고, 공통 구현은 디렉터리 선점, 재시도, hook 비활성화와 반납을 담당한다. 실제 Git을 사용한 양쪽 경합 시험과 실패 후 작업 트리 목록 복원을 확인했다. Rust와 C++ 모두 일괄 빌드와 증분 빌드의 결과가 일치했다. [시험별 결과](../../structural-work-2026-11-30/worktree-done.md)

Rust의 호출 지점 수집을 `collect_sites`로 옮겼다. 참조·추가 호출을 모은 뒤 프로세스와 워커 호출을 보태고, logger 분석이 이 목록을 읽는다. 리팩터링 직전과 직후의 실행 파일로 고정 자기 저장소와 소멸 예제를 다시 분석했다. [엣지·호출·MIR 통계와 파일 해시](../../structural-work-2026-11-30/final/collector-equivalence.json)

## 지도와 소스의 대응

Rust·C/C++ 단일 빌드의 CLI 요약과 `--report`에 Git HEAD, 변경 상태, 읽은 파일 수, 정렬한 경로·내용의 SHA-256을 기록한다. 같은 HEAD의 추적 파일과 미추적 모듈을 각각 수정하자 소스 해시가 달라졌다. 같은 내용을 두 번 읽은 결과는 같았다. Git이 없는 디렉터리에서도 소스 해시를 얻었고 Git 상태는 `unknown`이었다. 이 해시는 그래프 조립기가 읽은 텍스트의 범위에 한정된다. [빌드 가이드](BUILD-GUIDE.md#스냅샷-소스-식별) · [Rust 대조 결과](../../structural-work-2026-11-30/source-acceptance.json) · [C/C++ 보고서](../../structural-work-2026-11-30/cpp-source-report.json)

## MIR 비용과 캐시 채택 판정

같은 머신·툴체인에서 저장소별로 빈 Cargo 타깃 디렉터리 1회와 같은 디렉터리 재실행 3회를 측정했다. 모든 실행에서 자기 저장소 9/9, RTT 13/13개 타깃의 MIR을 수집했다. 단위는 초다. [개별 실측값](../../structural-work-2026-11-30/benchmark-summary.json)

| 입력 | 첫 전체 빌드 | 첫 MIR | 반복 MIR 3회 | 반복 MIR 중앙값 |
|---|---:|---:|---|---:|
| 자기 저장소 | 234.26 | 176.0 | 50.8, 54.6, 58.2 | 54.6 |
| RTT | 162.03 | 117.1 | 25.5, 29.8, 25.5 | 25.5 |

**MIR 영구 캐시는 보류했다.** 절차적 매크로가 읽는 환경변수만 바꾸자, 같은 출력 경로를 재사용한 후보는 이전 소멸 호출을 남겼다. 새로 수집한 MIR에서는 그 호출이 사라졌다. 빌드 스크립트와 절차적 매크로의 전이 의존성을 제외하고 남은 후보는 자기 저장소 1/9개(`atlas-layout`), RTT 0/13개였다. 해당 타깃의 중앙값 절감은 약 0.64초로 자기 저장소 반복 MIR의 약 1.2%에 해당한다. 계획의 전체 30% 기준에 미달한다. [잘못된 재사용 재현](../../structural-work-2026-11-30/cache-experiment.json) · [단일 타깃 측정](../../structural-work-2026-11-30/cache-layout.json)

## 통합 검증과 RTT

Windows 릴리스 실행 파일에서 공개 CLI의 `build → validate → pack`을 실행했다. Linux에서는 CMake·libclang·WASM·뷰어가 준비된 환경에서 `scripts/check.sh`가 통과했다. 고정 자기 저장소와 소멸 예제 모두 호출 수집 분리 전후 atlas JSON이 바이트 단위로 같았고, 호출 지점·미해결 호출·MIR 수집과 해석 통계도 같았다. [전체 검사 로그](../../structural-work-2026-11-30/ci-final.log) · [릴리스 검증 로그](../../structural-work-2026-11-30/final-acceptance.log)

현재 작업 트리를 색인한 지도에는 함수 1,950개와 엣지 4,446개가 있다. MIR 9/9개 타깃을 수집했고 `validate`는 오류 0건, 경고 802건으로 통과했다. 고정 입력과 현재 작업 트리 모두 최단 경로는 `run_build → build_cpp → build_with → parse_all → run_worker → worker_lines`다. 현재 지도의 보고서는 커밋 `bcd61c3`의 변경된 작업 트리에서 읽은 소스 164개를 식별한다. [현재 작업 트리 구조도](../../structural-work-2026-11-30/final/current/map.html) · [대응 빌드 보고서](../../structural-work-2026-11-30/final/current/report.json) · [검증 경고 목록](../../structural-work-2026-11-30/final/current/validation.log)

RTT 고정 커밋 `bb079a6`의 기존 엣지 4,801쌍이 그대로 유지됐다. 이 중 374쌍에서 조건 표시만 바뀌었다. 아래 분모는 기존 감사에서 소스·컴파일러 자료와 대조한 관계의 수다. 일반 직접 호출 3쌍은 여전히 누락되어 있다. [RTT 지도](../../structural-work-2026-11-30/final/rtt/map.html) · [빌드 보고서](../../structural-work-2026-11-30/final/rtt/report.json) · [정답 집합 대조](../../structural-work-2026-11-30/final/rtt/accuracy.json) · [기존 엣지 대조](../../structural-work-2026-11-30/final/rtt/pair-diff.json)

| RTT 검증 항목 | 결과 |
|---|---:|
| 감사에서 식별한 제품 함수 | 2,417/2,417 |
| 일반 직접 호출 | 3,284/3,287 |
| 구체 타입을 아는 trait 호출 | 34/34 |
| 기존에 검증한 실행 가능한 소멸 호출 | 28/28 |
| 추가 확인분을 포함한 전체 소멸 호출 | 31쌍 |
| 실행되지 않는 것으로 확인한 소멸 호출의 오탐 | 0건 |
| 제품에서 테스트용 fake로 가는 동적 호출 오탐 | 0건 |
