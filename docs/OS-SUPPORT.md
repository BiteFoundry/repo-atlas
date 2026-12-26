# Linux, Windows, macOS에서 쓰기

repo-atlas는 Linux(Ubuntu 24.04)와 Windows(x64, MSVC)에서 빌드하고 시험하며, macOS(Apple silicon)는 CI가 실행 파일을 빌드한다. 이 문서는 세 OS마다 무엇을 시험했는지, Windows와 macOS에서 C/C++ 저장소의 지도를 만드는 순서를 적는다. C/C++ 추출기의 규칙은 `docs/BUILD-GUIDE.md` 2.8, 이 문서를 처음 만든 작업의 기록은 `docs/archive/result-cpp3/C3-4.md`.

## 1. 한눈에

| 항목 | Linux | Windows | macOS |
|---|---|---|---|
| 실행 파일(`repo-atlas`, `atlas-harness`) | 빌드하고 돌림. 릴리스는 `x86_64`/`aarch64-unknown-linux-gnu`(glibc 2.28 이상, AlmaLinux 8 / RHEL 8+ 지원) | MSVC 툴체인(`x86_64`/`aarch64-pc-windows-msvc`)으로 Windows에서 빌드하고 돌림. 릴리스도 이 타깃. Linux에서 `x86_64-pc-windows-gnu`로 교차 빌드도 됨 | CI(`macos-15`)와 릴리스가 `aarch64`/`x86_64-apple-darwin`으로 빌드함. 시험은 돌리지 않음 |
| Rust 저장소 `build` | 시험함(고정 사례, uv, qdrant, mdBook) | 시험함(`cargo test --workspace`의 고정 사례) | 시험하지 않음 |
| `pack`, `tui`, `diff`, `mcp`, `atlas-harness` | 시험함 | 시험함(`cargo test --workspace`) | 시험하지 않음. OS에 기대는 코드가 없음 |
| libclang 찾기 | 시험함(`/usr/lib/llvm-18/lib`, `LIBCLANG_PATH`) | 시험함(`C:\Program Files\LLVM\bin\libclang.dll`, `LIBCLANG_PATH`) | 찾는 폴더 목록과 안내 글을 단위 시험으로 확인. 실제 불러오기는 시험하지 않음 |
| 컴파일 명령과 C/C++ 고정 사례 | gcc, clang 명령. 공개 저장소 다섯과 고정 사례 전부 | `cl.exe`, `clang-cl` 명령을 clang 옵션으로 바꾸는 것, Windows식 명령 나누기, MSVC 헤더로 읽는 고정 사례를 시험함. POSIX 헤더(`pthread.h`, `unistd.h`, `getopt.h` 등)를 쓰는 고정 사례(`cpp-indirect`, `cpp-tests`, `cpp-cli`, `cpp-http`)의 정답 대조는 Linux나 WSL에서 함 | `-isysroot`를 더하는 것만 단위 시험 |
| 경로 | 그대로 | `\`, 드라이브 문자, 대소문자, `\\?\`, UNC 경로가 같은 상대 경로(`/`)가 되는 것을 단위 시험과 Windows 파일 시스템에서 확인 | Linux와 같음 |
| 파싱 프로세스(`cpp-worker`) | 시험함 | 시험함 | 시험하지 않음. 표준 라이브러리의 프로세스 실행과 파이프만 씀 |

프로파일링에 쓰는 함수 심볼은 Linux와 macOS에서는 릴리스 실행 파일 안에 있고(Linux는 `.symtab`, DWARF는 뺌), Windows에서는 GitHub Release의 `repo-atlas-<태그>-<타깃>-symbols.zip`에 든 PDB(`repo_atlas.pdb`, `atlas_harness.pdb`)에 있다.

데이터의 파일 경로와 함수 id는 OS와 상관없이 저장소 폴더에서 본 상대 경로이고 `/`로 나눈다. 같은 저장소의 같은 커밋이면 Linux와 Windows의 데이터가 같아야 한다. 다만 C/C++는 표준 라이브러리 헤더가 OS마다 달라(glibc와 MSVC) 저장소 밖으로 가는 호출 수와 `#ifdef _WIN32` 아래 코드가 다를 수 있다.

## 2. Windows

### 2.1 필요한 것

| 무엇 | 어떻게 | 왜 |
|---|---|---|
| `repo-atlas.exe`, `atlas-harness.exe` | GitHub Release의 `repo-atlas-<태그>-x86_64-pc-windows-msvc.zip`, 또는 Windows에서 Rust 1.99.1(MSVC)로 `cargo build --release -p atlas-cli -p atlas-harness`. Linux에서 교차 빌드하려면 `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc cargo build --release --target x86_64-pc-windows-gnu -p atlas-cli -p atlas-harness`(`target/x86_64-pc-windows-gnu/release/`). `CC_x86_64_pc_windows_gnu`는 `atlas-go`가 쓰는 tree-sitter의 C 소스를 Windows용으로 컴파일하는 데 필요함 | 뷰어와 글꼴이 `repo-atlas.exe` 안에 들어 있어 실행 파일만 옮기면 됨 |
| LLVM | `winget install LLVM.LLVM`이나 LLVM 배포 페이지의 `LLVM-<버전>-win64.exe`. `C:\Program Files\LLVM\bin`에 `libclang.dll`, `clang.exe`, `clang++.exe`가 생김 | `libclang.dll`은 C/C++ 색인(64비트여야 함). `clang`/`clang++`은 기본으로 하는 Mono-IR(LLVM IR에서 템플릿·람다 호출을 되찾음)이 PATH에서 찾아 씀. `--no-ir`이면 없어도 됨 |
| C/C++ 표준 헤더 | Visual Studio 2022나 Build Tools for Visual Studio 2022의 "C++를 사용한 데스크톱 개발" | LLVM의 clang은 기본 타깃이 `x86_64-pc-windows-msvc`라서 MSVC의 헤더를 찾아 씀 |
| CMake, Ninja | `winget install Kitware.CMake Ninja-build.Ninja`, 또는 Visual Studio의 "Windows용 C++ CMake 도구"(둘 다 들어 있음) | CMake 저장소의 컴파일 명령. Visual Studio 생성기는 `compile_commands.json`을 쓰지 않으므로 Ninja가 있어야 함 |

Rust 저장소만 쓰면 LLVM, CMake, Ninja는 없어도 된다(`rust-analyzer`는 있어야 함).

### 2.2 libclang을 찾는 차례

1. `LIBCLANG_PATH`가 있으면 그곳만 봄(폴더나 `libclang.dll` 파일)
2. clang-sys가 보는 곳: `llvm-config --prefix`의 `bin`과 `lib`, `LD_LIBRARY_PATH`, `LIBRARY_PATH`, `C:\Program Files*\LLVM\lib`와 옆의 `bin`, `C:\LLVM`, Scoop, MSYS2, Visual Studio 안의 LLVM(`VC\Tools\Llvm`)
3. 2에서 못 찾으면 repo-atlas가 더 봄: `PATH`의 폴더마다, `%ProgramFiles%\LLVM\bin`(Windows가 C: 아닌 드라이브에 있을 때), `%LOCALAPPDATA%\Programs\LLVM\bin`, `%USERPROFILE%\scoop\apps\llvm\current\bin`, Developer Command Prompt의 `%VCINSTALLDIR%Tools\Llvm\x64\bin`. 찾으면 그 폴더를 `LIBCLANG_PATH`로 정해 같은 명령을 한 번 더 실행함(파싱 프로세스도 이것을 물려받음)
4. 그래도 없으면 C/C++ build만 다음 안내와 함께 멈춤(종료 코드 2). Rust build는 영향이 없음

```
repo-atlas: libclang을 불러오지 못함 (…). Windows: LLVM을 설치(winget install LLVM.LLVM 또는 …LLVM-<버전>-win64.exe)하면 C:\Program Files\LLVM\bin\libclang.dll이 생김. 다른 곳에 있으면 그 폴더를 PATH에 넣거나 LIBCLANG_PATH=<libclang.dll이 있는 폴더>. 64비트 libclang이어야 함
```

### 2.3 컴파일 명령

repo-atlas가 찾는 차례는 Linux와 같고(`--compile-commands`, `atlas.toml`의 `[cpp] compile_commands`, 폴더의 `compile_commands.json`, `build/compile_commands.json`), Windows를 위해 하나를 더 본다: Visual Studio의 "폴더 열기"가 CMake 프로젝트를 빌드하는 `out/build/<프리셋>/compile_commands.json`. 둘 이상이면 고르라는 오류를 낸다.

| 저장소 | 할 일 |
|---|---|
| CMake | Developer Command Prompt(아래 2.5)에서 `repo-atlas build <폴더>`. repo-atlas가 `cmake -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON`으로 configure만 하고 CMake 타깃 이름도 읽음 |
| CMake, 직접 configure | `cmake -S . -B build -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` 뒤 `repo-atlas build . ` (`build/compile_commands.json`을 찾음) |
| Visual Studio "폴더 열기" CMake | 기본 생성기가 Ninja. `CMakePresets.json`의 `cacheVariables`에 `"CMAKE_EXPORT_COMPILE_COMMANDS": "ON"`을 두면 `out/build/<프리셋>/`에 생기고 repo-atlas가 찾음 |
| CMake의 Visual Studio 생성기(`-G "Visual Studio 17 2022"`) | `compile_commands.json`을 만들지 않음. 위처럼 Ninja로 다른 빌드 폴더에 configure할 것. repo-atlas가 configure한 빌드 폴더가 예전에 Visual Studio 생성기로 만들어졌으면 그 폴더를 지우라는 오류를 냄 |
| `.sln`, `.vcxproj`만 있는 MSBuild 프로젝트 | MSBuild는 `compile_commands.json`을 만들지 않음. CMake로 옮기거나 이 파일을 만드는 다른 도구를 쓴 뒤 `--compile-commands`로 줌 |
| Makefile(MinGW, MSYS2) | 시험하지 않음. MSYS2의 `bear`로 만든 파일은 될 것으로 보지만, libclang이 MSVC 헤더로 읽으므로 MinGW 전용 코드는 오류가 날 수 있음 |

MSVC 명령(`cl.exe`, `clang-cl`, `--driver-mode=cl`)은 repo-atlas가 libclang이 받는 clang 옵션으로 바꾼다. 옵션은 `/`와 `-` 둘 다 받는다.

| MSVC | clang |
|---|---|
| `/I x`, `/D x`(`#`은 `=`), `/U x` | `-Ix`, `-Dx`, `-Ux` |
| `/FI x`, `/external:I x`, `-imsvc x` | `-include x`, `-isystem x` |
| `/TC`, `/TP`, `/Tc x`, `/Tp x` | `-x c`, `-x c++` |
| `/std:c++17`, `/std:c++20`, `/std:c++latest`, `/std:c11`, `/std:c17` | `-std=c++17`, `-std=c++20`, `-std=c++2c`, `-std=c11`, `-std=c17`(파일 언어에 맞는 것만) |
| `/EHsc`, `/EHs`, `/EHa`, `/GX` | `-fexceptions -fcxx-exceptions` |
| `/MD`, `/MDd`, `/MT`, `/MTd` | clang-cl이 정하는 매크로(`_MT`, `_DLL`, `_DEBUG`) |
| `/J`, `/clang:x`, `-Xclang x` | `-funsigned-char`, `x`, `-Xclang x` |
| `-f…`, `-m…`(`:` 없는 것), `--…`, `-std=`, `-isystem`, `-target` | 그대로 |
| `/Fo`, `/Fd`, `/O2`, `/W4`, `/Zc:`, `/permissive-`, `/utf-8`, `/nologo`, `/c` 등 나머지 | 뺌(선언을 바꾸지 않고, libclang이 모르는 옵션은 번역 단위를 멈추게 함). `/link` 뒤는 모두 뺌 |

- 컴파일러가 Windows식(`C:\…\cl.exe`, `….exe`, `clang-cl`)이면 Windows 인용 규칙을 쓴다. `/usr/bin/c++` 같은 POSIX 컴파일러 경로에는 Windows에서도 POSIX 규칙을 적용한다. 컴파일러 이름만 있는 `command`는 작은따옴표로 감싼 경로가 있으면 POSIX 규칙을, 모호하면 호스트 기본 규칙을 쓴다. `arguments` 배열은 다시 나누지 않고, 응답 파일을 펼칠 때 컴파일러 경로로 문법을 고른다.
- 응답 파일 `@파일`(명령의 폴더에서 본 경로)은 읽어서 그 자리에 펼친다. UTF-8과 BOM이 있는 UTF-16을 읽는다. 없는 응답 파일은 뺀다

### 2.4 경로

- 저장소 폴더와 각 파일을 `\\?\` 없는 꼴로 정리하고(`\\?\C:\x`는 `C:\x`, `\\?\UNC\srv\share`는 `\\srv\share`), 저장소 안인지 볼 때 Windows 경로는 `\`와 `/`, 드라이브 문자와 이름의 대소문자, `.`과 `..`을 가리지 않는다
- 데이터의 `file`, 내부 연결 함수 id의 `@파일`, 보고서의 `파일:줄`은 저장소에서 본 상대 경로이고 `/`로 나눈다. 보고서의 `compileCommands`, `cmakeBuildDir`처럼 저장소 밖을 가리키는 값만 OS의 꼴
- 네트워크 드라이브(`\\server\share\repo`, 문자를 붙인 드라이브)도 같은 규칙이지만 시험하지 않음
- `atlas.toml`의 `exclude`는 `/`로 적는다(`third_party/`)

### 2.5 Windows에서 시험하는 순서

아래는 이 저장소의 합성 고정 사례 `fixtures\cpp-mini`(C++/C, 표준 라이브러리만, CMake)로 해 보는 순서다. PowerShell이 아니라 "x64 Native Tools Command Prompt for VS 2022"(시작 메뉴의 Visual Studio 2022 폴더)에서 한다. 이 창에서는 `cl.exe`와 CMake, Ninja(Visual Studio에 든 것)가 PATH에 있다.

1. 설치: Visual Studio 2022나 Build Tools(C++를 사용한 데스크톱 개발), LLVM, 필요하면 CMake와 Ninja(2.1)
   ```
   winget install LLVM.LLVM
   winget install Kitware.CMake Ninja-build.Ninja
   ```
2. 이 저장소를 받고(`git clone`), `repo-atlas.exe`를 그 폴더에 둔다
3. 실행 파일 확인
   ```
   repo-atlas.exe --help
   repo-atlas.exe build --help
   where libclang.dll
   dir "C:\Program Files\LLVM\bin\libclang.dll"
   ```
4. repo-atlas가 configure하게 두고 만들기(타깃 이름까지 나옴)
   ```
   repo-atlas.exe build fixtures\cpp-mini --out cpp-mini.json --report cpp-mini.report.json
   ```
   끝에 함수, 엣지, 커맨드 수가 나온다. 이 고정 사례의 정답(`expected.json`)은 함수 48개, 엣지 62개이고 그중 C1 단계가 함수 48개, 엣지 51개다(아래 6이 C1을 대조)
5. 직접 configure한 컴파일 명령으로도 만들기
   ```
   cmake -S fixtures\cpp-mini -B %TEMP%\cpp-mini-build -G Ninja -DCMAKE_EXPORT_COMPILE_COMMANDS=ON
   repo-atlas.exe build fixtures\cpp-mini --compile-commands %TEMP%\cpp-mini-build\compile_commands.json --out cpp-mini2.json
   ```
   이때는 File API 응답이 없어 타깃이 맨 위 폴더 단위가 된다
6. 정답과 견주기(Node.js가 있으면)
   ```
   node scripts\cpp-compare.mjs fixtures\cpp-mini\expected.json cpp-mini.json --stage C1
   ```
7. 경로가 `/`인지 보기(PowerShell)
   ```
   (Get-Content cpp-mini.json -Raw | ConvertFrom-Json).base.functions | Select-Object -First 5 id, file
   ```
   `file`이 `src/shapes.cpp`, `include/mini/stack.hpp`처럼 나와야 한다. `\`나 `C:`가 보이면 잘못된 것
8. 화면 열기
   ```
   repo-atlas.exe pack cpp-mini.json --out cpp-mini.html
   start cpp-mini.html
   repo-atlas.exe tui cpp-mini.json
   ```
9. 파싱 프로세스 여럿과 하나가 같은 데이터인지 보기
   ```
   repo-atlas.exe build fixtures\cpp-mini --jobs 1 --out j1.json
   repo-atlas.exe build fixtures\cpp-mini --jobs 4 --out j4.json
   fc /b j1.json j4.json
   ```
10. libclang이 없을 때의 안내 보기: 새 창에서 `set LIBCLANG_PATH=C:\없는폴더` 뒤 4를 다시 하면 2.2의 안내가 나와야 한다
11. Developer Command Prompt 밖(보통 PowerShell)에서 CMake가 컴파일러를 못 찾으면, LLVM의 clang으로 configure하게 한다. clang은 Visual Studio를 스스로 찾는다. 저장소의 `atlas.toml`에
    ```toml
    [cpp]
    cmake_args = ["-DCMAKE_C_COMPILER=clang", "-DCMAKE_CXX_COMPILER=clang++"]
    ```

막히면 화면의 오류 전체와 `--report` 파일의 `compileCommands`, `failedUnits`, `errors`를 함께 남긴다.

## 3. macOS

### 3.1 필요한 것

- `repo-atlas`, `atlas-harness`: GitHub Release의 `repo-atlas-<태그>-aarch64-apple-darwin.tar.gz`(Apple silicon), 또는 macOS에서 Rust 1.99.1로 `cargo build --release -p atlas-cli -p atlas-harness`. `ci.yml`과 `release.yml`이 `macos-15`에서 이 두 실행 파일을 빌드한다. macOS에서 시험(`cargo test`)과 C/C++ 분석은 돌려 보지 않았다
- libclang: `xcode-select --install`(Command Line Tools의 `/Library/Developer/CommandLineTools/usr/lib/libclang.dylib`)이나 `brew install llvm`(Apple silicon은 `/opt/homebrew/opt/llvm/lib/libclang.dylib`)
- CMake, Ninja: `brew install cmake ninja`. Makefile 저장소는 `brew install bear` 뒤 `bear -- make`
- C/C++ 분석에 Homebrew LLVM을 쓸 때는 그 `clang`/`clang++`이 Apple Clang보다 먼저 잡히게 하고 SDK 경로를 준다. Mono-IR이 PATH의 `clang++`로 LLVM IR을 만드는데, libclang과 판이 다른 Apple Clang이 잡히면 안 된다
  ```
  export PATH="$(brew --prefix llvm)/bin:$PATH"
  export SDKROOT="$(xcrun --show-sdk-path)"
  ```

### 3.2 libclang을 찾는 차례

1. `LIBCLANG_PATH`
2. clang-sys가 보는 곳: `llvm-config --prefix`, `/usr/local/opt/llvm*/lib`(Intel Homebrew), Command Line Tools, `xcode-select --print-path`의 Xcode
3. repo-atlas가 더 봄: `$HOMEBREW_PREFIX/opt/llvm/lib`, `/opt/homebrew/opt/llvm/lib`, `llvm@19` 같은 판 폴더(새 판부터), MacPorts의 `/opt/local/libexec/llvm-*/lib`. 찾으면 Windows처럼 `LIBCLANG_PATH`를 정해 한 번 더 실행
4. 없으면 `brew install llvm`이나 `xcode-select --install`을 하라는 안내와 함께 멈춤

### 3.3 SDK

macOS의 컴파일러는 `xcrun`으로 SDK를 스스로 찾지만 libclang은 그렇지 않아 `<stdio.h>`를 못 찾을 수 있다. 그래서 컴파일 명령에 `-isysroot`나 `--sysroot`가 없으면 `SDKROOT`, 없으면 `xcrun --show-sdk-path`의 SDK를 `-isysroot`로 더한다.

### 3.4 시험하는 순서

```
git clone <이 저장소> && cd repo-atlas
cargo build --release -p atlas-cli -p atlas-harness
export PATH="$(brew --prefix llvm)/bin:$PATH" SDKROOT="$(xcrun --show-sdk-path)"
./target/release/repo-atlas build fixtures/cpp-mini --out cpp-mini.json --report cpp-mini.report.json
node scripts/cpp-compare.mjs fixtures/cpp-mini/expected.json cpp-mini.json --stage C1
./target/release/repo-atlas pack cpp-mini.json --out cpp-mini.html && open cpp-mini.html
```

## 4. Linux

- 시험한 곳: Ubuntu 24.04, clang 18.1.3(`/usr/lib/llvm-18/lib`), cmake 3.28.3, ninja 1.11.1, bear 3.1.3, gcc 13
- libclang: Ubuntu는 `apt install libclang-18-dev`(또는 `libclang1-18`), AlmaLinux/RHEL 8+는 `dnf install clang-libs`(또는 `clang-devel`). clang-sys가 `/usr/lib*/…`를 찾으므로 보통 `LIBCLANG_PATH`가 없어도 됨
- `clang`/`clang++`: Ubuntu는 `apt install clang`, AlmaLinux/RHEL 8+는 `dnf install clang`. 기본으로 하는 Mono-IR이 씀
- 릴리스 실행 파일은 `cargo-zigbuild`로 glibc 2.28을 타깃해 빌드하므로 AlmaLinux 8 / RHEL 8(glibc 2.28) 이상에서 돎
- 고정 사례(cpp-core, cpp-mini, cpp-indirect, cpp-tests, cpp-cli, cpp-http)와 공개 저장소 다섯(lz4, leveldb, ninja, curl, rocksdb)의 정답 대조는 `watch/cpp/README.md`

## 5. 확인한 것과 하지 못한 것

| OS | 확인함 | 하지 못함 |
|---|---|---|
| Linux (Ubuntu 24.04) | `scripts/check.sh` 전부, C/C++ 고정 사례 전부와 공개 저장소 다섯의 정답 대조. CI `linux` job이 PR마다 `check.sh`를 돌림 | |
| Windows (x64, MSVC) | `repo-atlas.exe`와 `atlas-harness.exe`의 네이티브 빌드와 실행, `cargo test --workspace`(실제 `libclang.dll` 불러오기, MSVC 헤더로 읽기, Windows 경로, 파싱 프로세스 포함). CI `windows` job이 PR마다 돌림 | POSIX 헤더를 쓰는 C/C++ 고정 사례(`cpp-indirect`, `cpp-tests`, `cpp-cli`, `cpp-http`)의 정답 대조는 Linux나 WSL에서 함. `check.sh`(bash, 뷰어 재현성, oracle)도 Linux나 WSL에서. 네트워크 드라이브, MinGW Makefile 저장소 |
| macOS (Apple silicon) | `repo-atlas`와 `atlas-harness`의 릴리스 빌드(CI `macos` job, `release.yml`). libclang 후보 폴더와 `-isysroot` 더하기(단위 시험) | `cargo test`, 실제 `libclang.dylib` 불러오기, C/C++ 저장소 분석 |
