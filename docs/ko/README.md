# RepoMap (한국어)

**로컬 저장소를 위한 시간축 코드 인텔리전스.**
코드베이스가 어떻게 구성되어 있고, 어떻게 흐르며, 어떻게 바뀌어 왔는지 파악합니다.

> 이 문서는 [영문 README](../../README.md)의 핵심을 옮긴 것입니다. 내용이
> 다르면 영문 문서가 기준입니다. 명령, 옵션, 출력 형식은 번역하지 않습니다.

![RepoMap 데스크톱 앱에서 자기 소스의 코드 건강도를 보는 화면](../images/health.png)

## RepoMap이란?

RepoMap은 로컬 코드베이스를 색인해 다음을 살펴볼 수 있게 해 주는 오픈 소스
데스크톱·명령줄 도구입니다.

- **구조**: 파일, 모듈, 패키지, 심볼과 그 사이의 의존 관계
- **흐름**: 심볼 사이의 정적 호출·의존 경로(정방향과 역방향)
- **변경**: 두 커밋, 스냅샷, 작업 트리 사이에서 파일·심볼·관계·흐름 수준의 차이
- **이력**: 이름 변경과 이동을 거친 심볼의 계보와 그 심볼을 건드린 커밋
- **영향**: 변경으로 영향을 받을 가능성이 높은 코드와 테스트, 그리고 각 결과의 근거 경로

AI 코딩 도우미에 넘길 수 있는, 크기가 제한되고 검토 가능한 **컨텍스트 번들**도
만들 수 있습니다. RepoMap은 이 번들을 어디에도 보내지 않으며, 무엇을 공유할지는
사용자가 정합니다.

## 원칙

| 원칙 | 실제 의미 |
|---|---|
| 로컬 우선 | 분석은 사용자의 컴퓨터에서만 실행됩니다. 서버도 계정도 없습니다. |
| 오프라인 우선 | 기본적으로 네트워크에 접속하지 않습니다. 네트워크 기능이 있는 크레이트는 빌드에서 금지됩니다. |
| 개인정보 우선 | 소스 파일은 읽기 전용으로 엽니다. 비밀 파일은 스캔에서 제외되고, 로그에는 소스 텍스트가 남지 않습니다. |
| 크로스 플랫폼 | 하나의 Rust 코드베이스로 Windows, macOS, Linux를 지원합니다. |
| 성능 우선 | 스트리밍 파싱, 상한이 있는 큐, 디스크 기반 색인, 부분 그래프를 사용합니다. |
| AI 중립 | 컨텍스트는 어떤 도구에서도 쓸 수 있는 Markdown/JSON/Text/Mermaid로 출력됩니다. |
| 정직한 분석 | 정적 분석 결과에는 근거와 신뢰도가 붙습니다. 해석하지 못했거나 잘린 결과는 숨기지 않고 표시합니다. |

**하지 않는 것:** SaaS, 웹 서버, WebView, 회원 가입, 외부 AI 호출, 코드 자동 수정,
IDE 역할, 정적 분석 결과를 런타임 추적처럼 보여 주는 것.

## 지원 언어

Python, JavaScript, TypeScript, Rust, Go, Java, C#, C, C++의 9개 언어를 모듈 수준
해석(L3)까지 지원합니다. 언어별 해석 규칙과 한계는
[language-support.md](../language-support.md)에 있습니다.

## 설치

[GitHub Releases](https://github.com/mutantsue/RepoMap/releases)에서 플랫폼에 맞는
압축 파일을 내려받습니다. Linux, macOS, Windows 각각 x64와 ARM64용이 있습니다.
`SHA256SUMS`로 무결성을 확인한 뒤 압축을 풀고, `repomap`과 `repomap-desktop`을
`PATH`에 있는 폴더에 두면 됩니다.

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

macOS에서는 `shasum -a 256 --check --ignore-missing SHA256SUMS`를 사용합니다.
배포 바이너리는 아직 코드 서명이 되어 있지 않습니다. 체크섬을 확인한 뒤,
macOS에서는 `xattr -dr com.apple.quarantine <압축을 푼 폴더>`로 격리 속성을
지우고, Windows에서는 SmartScreen 경고가 나오면 **추가 정보 → 실행**을 선택합니다.
자세한 내용은 [platforms.md](../platforms.md#installing-a-release)를 참고하세요.

### 소스에서 빌드

[`rust-toolchain.toml`](../../rust-toolchain.toml)에 고정된 Rust 툴체인(`rustup`이
자동으로 설치)과 C 컴파일러(Tree-sitter 문법과 SQLite를 소스에서 빌드)가
필요합니다.

```bash
git clone https://github.com/mutantsue/RepoMap.git
```

```bash
cd RepoMap && cargo build --release
```

바이너리는 `target/release/repomap`(CLI)과 `target/release/repomap-desktop`(GUI)에
만들어집니다. Linux 데스크톱 앱은 실행할 때 X11 또는 Wayland, `libxkbcommon`,
OpenGL 라이브러리가 필요합니다.

## 사용법

### 명령줄

```bash
repomap index ./project
repomap update ./project
repomap search ./project --query AuthService
repomap impact ./project --file src/auth.rs
repomap diff ./project --from HEAD~1 --to WORKTREE
repomap flow ./project --symbol AuthService --direction callers --depth 4
repomap history ./project --symbol AuthService
repomap context ./project --symbol AuthService --include-history --include-flow
repomap metrics ./project --compare main
repomap export ./project --to mermaid --level module
```

모든 명령은 버전이 매겨진 스키마로 `--format json`을 지원하고, 데이터는 stdout,
진단 메시지는 stderr로 내보내며, 고정된 종료 코드를 사용합니다. 전체 규약은
[cli.md](../cli.md)에 있습니다.

### 데스크톱 앱

`repomap-desktop`을 실행한 뒤 **File → Open folder…**(`Ctrl+O`), 시작 화면의 경로
입력, 또는 최근 프로젝트 목록에서 폴더를 엽니다. 색인과 업데이트(`F5`)는
백그라운드에서 실행되며, 작업 표시줄에 진행 상황이 나오고 모든 작업은 `Esc`로
취소할 수 있습니다. **Project → Watch for changes**를 켜면 파일이 바뀔 때 색인이
자동으로 갱신됩니다.

| 화면 | 내용 |
|---|---|
| Overview | 프로젝트와 색인 상태 |
| Search, Symbols, Code | 이름·경로·코드 검색, 선언 트리, 소스 보기 |
| Architecture | 패키지 → 모듈 → 파일 → 심볼로 내려가는 계층형 의존 그래프 |
| Changes, History | 두 리비전의 차이, Git 커밋 그래프와 스냅샷, 심볼 계보 |
| Flow, Impact | 호출 흐름(호출 대상·호출자), 근거 경로가 있는 영향 분석 |
| Code Health, Git | 복잡도·중첩·팬인/팬아웃, 변경 빈도와 핫스팟 |
| AI Context | 섹션별 토큰 비용 미리보기, 번들 생성과 복사(비밀 정보는 가려짐) |

![선택한 메서드의 영향 분석 화면](../images/impact.png)

macOS에서는 `Ctrl` 대신 `Cmd`를 사용합니다. `F1`을 누르면 모든 단축키를 볼 수
있습니다.

## 설정

설정 없이 동작합니다. 기본값은 사용자 설정 파일이나, 사용자가 직접 만든 경우에만
읽는 프로젝트 루트의 `repomap.toml`로 바꿀 수 있습니다.
[`repomap.example.toml`](../../repomap.example.toml)을 참고하세요.

색인 데이터는 프로젝트 밖에 저장됩니다.

| OS | 위치 |
|---|---|
| Windows | `%LOCALAPPDATA%\RepoMap` |
| macOS | `~/Library/Application Support/RepoMap` |
| Linux | `$XDG_DATA_HOME/RepoMap` 또는 `~/.local/share/RepoMap` |

`repomap cache clear`는 프로젝트의 색인 데이터만 지우며 소스 파일은 건드리지
않습니다.

## 보안과 개인정보

RepoMap은 소스 코드, 검색 색인, 이력을 민감한 데이터로 다룹니다. 소스는 읽기
전용으로 열고, 저장소의 코드·빌드 스크립트·매크로를 실행하지 않으며, 기본적으로
프로젝트 밖을 가리키는 심볼릭 링크를 따라가지 않고, 흔한 비밀 파일을 제외하며,
네트워크에 접속하지 않습니다. 이 동작은 네트워크를 차단한 환경에서 실행하는 보안
테스트로 매번 검증합니다. 전체 모델과 취약점 신고 방법은
[SECURITY.md](../../SECURITY.md)(영문)에 있습니다.

## 성능

측정 방법과 결과는 [benchmarks.md](../benchmarks.md)(영문)에 공개되어 있습니다.
파일 10,000개 규모의 합성 프로젝트에서 검색 p95는 5.6 ms, 취소 반응은 5 ms로
목표를 충족합니다. 반면 단일 파일 업데이트는 약 15초로 목표(1초)에 미치지
못합니다. 이는 1.0의 알려진 한계이며, 1.0 이후 가장 먼저 개선할 항목입니다.

## 문서

- [아키텍처](../architecture.md)
- [CLI 규약](../cli.md)
- [플랫폼 안내](../platforms.md)
- [언어 지원](../language-support.md)
- [벤치마크와 측정 방법](../benchmarks.md)
- [변경 내역](../../CHANGELOG.md)
- [로드맵](../roadmap.md)

영문 문서가 기준이며, 이 한국어 문서는 릴리스마다 함께 갱신합니다.

## 라이선스

[MIT](../../LICENSE)
