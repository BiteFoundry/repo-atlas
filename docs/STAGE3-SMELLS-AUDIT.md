# Stage 3 `atlas_smells` RocksDB 실코퍼스 정밀도 감사 (C10 / Gate 3)

- **대상 코퍼스**: RocksDB (`404` TU, `17,801` 함수, `90,420` 엣지, `14,140` 참조 심볼, `54.50 MB`)
- **실행 도구**: `repo-atlas mcp` (`atlas_smells`, 실행 시간 `73.1 ms`)
- **판정 기준**:
  - `TP`: 실제 리팩터링 후보 또는 구조적 결합/상태 위험으로 타당함
  - `Info` (구조적 사실, 비리팩터링 대상): 수치 자체는 정확하나 기본값 타입(`Status`/`Slice`)·공용 훅 등 의도적 설계
  - `FP`: 분석 한계(비활성 `#ifdef`, `const` 전역 `&` 취함 등)로 인한 오탐

---

## 1. 6종 탐지기별 집계 (RocksDB 전체)

| 탐지기 (`kind`) | 건수 | 비고 |
|---|---:|---|
| `god_function` | 668 | `lines >= 120` / `cyclomatic >= 20` / 깊은 중첩 / 높은 `fanOut` |
| `hub` | 1,428 | `fanIn >= 15` 또는 `fanIn >= 10 && callerFiles >= 5` |
| `module_cycle` | 1 | Tarjan SCC 크기 `>= 2` (52개 디렉터리 거대 강결합 1건) |
| `duplicate` | 2 | `semHash` 기반(`lines >= 15`), 비활성 `#ifdef` 스텁 그룹 2건 |
| `unreached` | 2,909 | `commands=1815`, `nowhereReach=unknown` 근거 동반 |
| `global_state` | 23 | `Atlas.refs` 기반 가변 전역 (`writers >= 1 && total >= 2` 또는 `writers >= 2`) |
| **합계** | **5,031** | |

---

## 2. 전체 상위 20건 (`atlas_smells` 기본 정렬) 수동 판정 표

> 기본 정렬은 `(severity, score DESC)` 순이므로 `module_cycle` (`score = 64,534`)과 `hub` (`score = 508–3,040`)가 상위 20건을 모두 차지합니다.

| 순위 | `kind` | 대상 (`file:line`) | 핵심 수치 | 판정 | 근거 |
|---:|---|---|---|---|---|
| 1 | `module_cycle` | `cache <-> db <-> db/blob <-> ... (52 modules)` | 52모듈, 64,014엣지 | **TP** | RocksDB 핵심 계층(`db`, `table`, `cache`, `options`, `env`, `utilities`)이 상호 의존 강결합 SCC를 형성 |
| 2 | `hub` | `Status::~Status` (`include/rocksdb/status.h:49`) | fanIn=2,394, files=323 | **Info** | 값 타입 오류 객체 소멸자 (`fanOut=0`, 의도적 공용 기본형) |
| 3 | `hub` | `Status::ok` (`include/rocksdb/status.h:343`) | fanIn=1,963, files=301 | **Info** | 값 타입 상태 검사 인라인 헬퍼 |
| 4 | `hub` | `Slice::Slice()` (`include/rocksdb/slice.h:37`) | fanIn=1,442, files=302 | **Info** | 기본 문자열 뷰 생성자 (`fanOut=0`) |
| 5 | `hub` | `Status::OK` (`include/rocksdb/status.h:191`) | fanIn=1,039, files=268 | **Info** | 성공 상태 팩터리 |
| 6 | `hub` | `Slice::Slice(const char *)` (`include/rocksdb/slice.h:53`) | fanIn=1,085, files=241 | **Info** | 값 타입 생성자 |
| 7 | `hub` | `Status::operator=(Status &&)` (`include/rocksdb/status.h:616`) | fanIn=937, files=219 | **Info** | 이동 대입 연산자 |
| 8 | `hub` | `Slice::Slice(const std::string &)` (`include/rocksdb/slice.h:45`) | fanIn=717, files=212 | **Info** | 값 타입 변환 생성자 |
| 9 | `hub` | `Slice::size` (`include/rocksdb/slice.h:64`) | fanIn=635, files=203 | **Info** | 읽기 전용 접근자 (`fanOut=0`) |
| 10 | `hub` | `IOStatus::~IOStatus` (`include/rocksdb/io_status.h:45`) | fanIn=686, files=118 | **Info** | I/O 오류 값 타입 소멸자 |
| 11 | `hub` | `Status::Status(Status &&)` (`include/rocksdb/status.h:611`) | fanIn=559, files=151 | **Info** | 이동 생성자 |
| 12 | `hub` | `Status::Status()` (`include/rocksdb/status.h:41`) | fanIn=510, files=163 | **Info** | 기본 생성자 |
| 13 | `hub` | `Slice::data` (`include/rocksdb/slice.h:61`) | fanIn=417, files=152 | **Info** | 읽기 전용 접근자 (`fanOut=0`) |
| 14 | `hub` | `SyncPoint::GetInstance` (`test_util/sync_point.cc:17`) | fanIn=461, files=129 | **TP** | 전역 테스트 동기화 싱글턴 — 129개 파일에 테스트 훅이 전역 결합 |
| 15 | `hub` | `SyncPoint::Process` (`test_util/sync_point.h:127`) | fanIn=458, files=128, fanOut=12 | **TP** | 전역 테스트 훅 디스패처 (`fanOut=12`) |
| 16 | `hub` | `Status::InvalidArgument` (`include/rocksdb/status.h:234`) | fanIn=427, files=120 | **Info** | 오류 팩터리 |
| 17 | `hub` | `Slice::Slice(const char *, size_t)` (`include/rocksdb/slice.h:40`) | fanIn=390, files=107 | **Info** | 값 타입 생성자 |
| 18 | `hub` | `Status::PermitUncheckedError` (`include/rocksdb/status.h:71`) | fanIn=310, files=141 | **Info** | 오류 체크 면제 유틸 |
| 19 | `hub` | `Status::NotSupported` (`include/rocksdb/status.h:227`) | fanIn=359, files=103 | **Info** | 오류 팩터리 |
| 20 | `hub` | `Status::Corruption` (`include/rocksdb/status.h:220`) | fanIn=290, files=109 | **Info** | 오류 팩터리 |

- **전체 상위 20건 요약**: `TP 3/20 (15%)`, `Info 17/20 (85%)`, `FP 0/20 (0%)` — 수치 오탐은 0건이나, `hub`의 점수 척도(`fanIn + 2*callerFiles`)가 `god_function`/`global_state`보다 커서 필터 없이 호출하면 `Status`/`Slice` 기본형 허브가 상위를 채움.

---

## 3. 탐지기별 상위 표본 수동 검증 (`kind` 필터 사용 시)

| `kind` | 표본 상위 항목 (`file:line`) | 핵심 수치 | 판정 | 근거 |
|---|---|---|---|---|
| `god_function` | `rocksdb::BuildTable` (`db/builder.cc:74`) | 543L, CC=96, params=33, fanOut=355 | **TP** | 33개 인자·355 fan-out의 대표적 거대 빌더 함수 |
| `god_function` | `CompactionJob::ProcessKeyValueCompactionWithCompactionService` (`db/compaction/compaction_service_job.cc:111`) | 966L, CC=155, fanOut=181 | **TP** | 966줄 단일 컴팩션 루프 |
| `god_function` | `SSTDumpTool::Run` (`tools/sst_dump_tool.cc:556`) | 864L, CC=179, nest=6 | **TP** | 864줄 CLI 분기 함수 |
| `god_function` | `VersionSet::ProcessManifestWrites` (`db/version_set.cc:6126`) | 686L, CC=129, nest=7, fanOut=152 | **TP** | 핵심 매니페스트 처리 거대 함수 |
| `god_function` | `DBImpl::BackgroundCompaction` (`db/db_impl/db_impl_compaction_flush.cc:5374`) | 777L, CC=120, fanOut=142 | **TP** | 핵심 백그라운드 컴팩션 오케스트레이터 |
| `global_state` | `rocksdb::iostats_context` (`monitoring/iostats_context_imp.h:12`) | writers=30, readers=25, total=45 | **TP** | 30개 함수가 직접 갱신하는 스레드 로컬 전역 상태 |
| `global_state` | `rocksdb::kNoopCacheItemHelper` (`include/rocksdb/advanced_cache.h:694`) | writers=6, readers=0 | **FP** | `extern const` 전역이지만 `&kNoopCacheItemHelper` 주소 취함이 보수적 `write`로 분류됨 |
| `global_state` | `rocksdb::env_wrapper_type_info` (`env/composite_env.cc:395`) | writers=5, readers=0 | **Info** | 비-`const` 파일 정적 옵션 등록 테이블 (`&` 전달) |
| `global_state` | `rocksdb::timer_mutex` (`db/periodic_task_scheduler.cc:23`) | writers=3, readers=0 | **TP** | 파일 정적 전역 뮤텍스 상태 |
| `global_state` | `rocksdb::perf_level` (`monitoring/perf_level_imp.h:12`) | writers=1, readers=65, total=66 | **TP** | 65개 함수가 읽고 전역 세터가 변경하는 스레드 로컬 전역 상태 |
| `duplicate` | `Builtin{Snappy,Zlib,BZip2,Xpress}CompressorV2::CompressBlock` (`util/compression.cc:520,613,712,1071`) | 4함수, 81L (`semHash`) | **FP** | 현재 빌드에서 코덱 매크로(`SNAPPY`/`ZLIB` 등)가 비활성이라 `#else` 3줄 스텁의 전처리 AST가 동일하나, 원문 줄 수(`81L`)에 비활성 `#ifdef` 블록이 포함됨 |
| `duplicate` | `Builtin{LZ4*,ZSTD}CompressorV2::CompressBlock` (`util/compression.cc:811,913,986,1182`) | 4함수, 67L (`semHash`) | **FP** | 위와 동일 (`#ifdef LZ4`/`ZSTD` 비활성 스텁) |
| `unreached` | `LazyWideColumnsBatch::MultiResolve` (`db/wide/lazy_wide_columns.cc:357`) | 300L, `commands=1815, nowhereReach=unknown` | **Info** | 라이브러리 공개 API 및 내부 구현 (`tests` 목록 미포함 빌드라 `nowhereReach=unknown` 근거 정상 표시) |

---

## 4. 보정 관찰 및 운영 권고

1. **에이전트 사용 패턴**: 리팩터링 대상 선정 시 `atlas_smells`를 필터 없이 전체 조회하기보다 `kind: "god_function"`, `kind: "global_state"`, `kind: "module_cycle"`처럼 탐지기별로 조회하고 `scope_prefix`로 대상 모듈을 좁혀 쓰는 것이 가장 높은 정밀도(`god_function` 상위 5건 **100% TP**, `global_state` 상위 5건 **60% TP / 20% Info / 20% FP**)를 냅니다.
2. **향후 개선 후보(범위 외, 기록만 유지)**:
   - `C1`에서 `const`-qualified `Global`에 대한 단항 `&`는 `read`로 유지하면 `kNoopCacheItemHelper`류 `global_state` FP를 제거할 수 있음. → **v0.3.0 반영 완료 (아래 5장)**
   - `hub` 탐지 시 `fanOut == 0`이고 `lines <= 5`인 사소한 값 타입 접근자/생성자를 가중 감점하면 `SyncPoint`·도메인 허브가 상위로 올라옴. → **v0.3.0 반영 완료 (아래 5장)**

---

## 5. `v0.3.0` 보정 전후 RocksDB 재실측 비교

- **측정 바이너리**: `repo-atlas 0.3.0` (Windows x64 릴리스 빌드, `--no-cache --jobs 16`, 404 TU, `unitsWithErrors = 0`, `irComplete = true`, `17,801` 함수 전부 `semLines` 기록 — 100%)
- **적용 보정**:
  1. `C1`: `const` 전역/필드 단항 `&` → `read` + 선언 `const` 대상의 `WRITE` 비트 제거 (`cache/19`)
  2. `C10 duplicate`: `semLines` 기준 활성 본문 `>= 10`줄 필터 (비활성 `#ifdef` 스텁 제외, `metrics.activeLines` 기록)
  3. `C10 hub`: `fanOut == 0 && semLines.unwrap_or(lines) <= 5` 순수 리프 → `severity: "low"`, `metrics.trivialLeaf: true`

### 5.1 탐지기별·성능 전후 비교

| 지표 | `v0.2.0` (Stage 3) | `v0.3.0` | 변화 및 근거 |
|---|---:|---:|---|
| `global_state` | 23 | **18** | `const` 선언 전역 5건 전부 제거 (`kNoopCacheItemHelper`, `kPropertiesBlockName`, `kEmptyNotFoundSQFC`, `kDummyObj`, `SentinelValue` → **0/5 잔존**). 잔여 18건 = 가변 전역 9건(TP) + 비-`const` `*_type_info` 9건(Info) |
| `duplicate` | 2 | **0** | `Builtin*CompressorV2::CompressBlock` 비활성 `#ifdef` 스텁 FP 2그룹(활성 5~6줄) 전부 제거. 임계값 `10`은 스텁 6줄 위로 설정(RocksDB에는 10줄 이상 실제 중복 표본 없음; 단위 테스트로 `semLines=15` TP 고정) |
| `hub` (전체 / `high+med` / `low`) | 1,428 / 1,428 / 0 | **1,428 / 1,093 / 335** | `Status::~Status`(전 1위, `semLines=0`), `Status::Status()`(`semLines=0`), `Slice::Slice`/`size`/`data` 등 순수 리프 **335건** `low` 강등 |
| `SyncPoint::GetInstance` / `Process` 순위 | 전체 14·15위 (hub 13·14위) | **전체 7·8위 (hub 6·7위)** | 순수 리프 8건이 상위 20에서 빠지며 도메인 전역 훅이 상승. 빈자리는 `fanOut >= 1`인 `Status`/`MutexLock`/`IOOptions`/`autovector` 래퍼가 채워 필터 없는 상위 20의 TP/Info 비율(3/20 vs 17/20)은 유지 — **리팩터링 후보 선정은 여전히 `kind` + `scope_prefix` 필터 사용을 권장** |
| `god_function` / `module_cycle` / `unreached` | 668 / 1 / 2,909 | **668 / 1 / 2,909** | 불변 |
| `rocksdb.json` 크기 | 54.50 MB | **54.84 MB** (`54,838,926 B`) | **+0.62%** (`semLines` 17,801함수 추가, 목표 `< +1%` 통과) |
| C++ 파싱 시간 (`--no-cache -j16`) | 72.07 s (178.4 ms/TU) | **73.94 s** (**183.0 ms/TU**) | +2.6% (오차 범위 내) |
| MCP 기동 / 조회 4종 p95 (`eval_perf.py`) | — | **658.5 ms** / **0.20–0.44 ms** | `search` 0.36 ms, `trace` 0.35 ms, `symbol` 0.20 ms, `refs` 0.44 ms (`<= 10 ms` 통과), `smells` p50 **60.9 ms** (p95 63.4 ms), RSS 196.2 MB |

