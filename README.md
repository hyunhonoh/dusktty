<p align="center">
  <img src="assets/icon-512.png" width="128" height="128" alt="dusktty 아이콘">
</p>

<h1 align="center">dusktty</h1>

<p align="center">
  Ghostty의 터미널 엔진으로 만든 맥 우선 터미널.<br>
  탭과 분할, 명령 팔레트, Ghostty 설정·테마, 내장 SSH를 한 창에서.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-12%2B-lightgrey" alt="macOS 12 이상">
  <img src="https://img.shields.io/badge/Windows-%EB%AF%B8%EB%A6%AC%EB%B3%B4%EA%B8%B0-lightgrey" alt="Windows 미리보기">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT 라이선스"></a>
</p>

<p align="center">
  <b>한국어</b> · <a href="README.en.md">English</a>
</p>

## 기능

- **탭과 분할**: 끌어서 탭 순서 바꾸기, 두 번 클릭해 탭 이름 짓기, 분할 경계선 끌어 크기 조절, 칸 크게 보기.
- **명령 팔레트**: 모든 동작을 이름으로 찾아 실행(한국어 화면에서는 영어 이름으로도). 검색, 설정 창도 있음.
- **Ghostty 호환**: Ghostty 설정을 읽고 dusktty 설정이 그 위에 덮임. Ghostty가 있으면 테마 전부, 없어도 내장 테마 14종. `theme = light:A,dark:B`로 밝은·어두운 모드를 따라 바뀜.
- **배치와 복원**: 창 배치를 이름으로 저장해 `--layout=이름`으로 열기. 끝낼 때의 창·탭·분할과 작업 폴더를 다음 실행 때 되살림(돌던 프로그램은 제외. `-e`나 PuTTY 주소로 띄운 실행은 기억하지도 지우지도 않음).
- **내장 SSH**: `~/.ssh/config`, 점프 호스트, 터널(설정에서 자동으로, 또는 팔레트 "포트 전달"로 그때그때). 연결 하나에 탭·분할을 더 열고, 파일을 끌어다 놓으면 서버로 올라가고 팔레트로 받음. 오래된 서버(DSA 키·SHA-1·CBC)에도 접속.
- **모든 칸에 같이 입력**: ⌘⌥I로 켜면 한 칸에서 친 것이 같은 탭의 모든 칸에 들어감(서버 여러 대에 같은 명령). 켜 두면 서버의 sudo 비밀번호도 모든 칸에 들어가니, 이미 풀린 칸에는 글자로 찍힐 수 있음.
- **명령 단위 이동**: ⌘↑/⌘↓로 스크롤백을 이전·다음 프롬프트로. 맥의 기본 셸이 zsh면 자동(셸 통합, `shell-integration = none`으로 끔). SSH·Windows 칸은 셸이 OSC 133을 보낼 때만 되고, 아니면 한 쪽씩 스크롤.
- **터미널 상태 되돌리기**: 끊긴 프로그램이 남긴 마우스 보고·키 모드는 알아서 끄고, 남아 있으면 편집 메뉴나 팔레트에서 직접 끔(스크롤백은 그대로).
- **그림**: kitty 그래픽 프로토콜로 보낸 그림을 칸 안에 그림(`kitten icat`, yazi 미리보기 등, SSH 너머에서도. Windows의 cmd·PowerShell 칸 제외).
- **명령줄**: `-e 명령`, `--항목=값`, PuTTY 방식 주소 `[-l 사용자] [-pw 비밀번호] [-P 포트] [사용자@]호스트`(비밀번호는 메모리에만).
- **알아서 챙기는 것**: 시작할 때 영문 입력, 비밀번호를 묻는 동안 보안 키보드 입력(맥), 위험한 여러 줄 붙여넣기 확인, 링크 ⌘클릭(Windows는 Ctrl+클릭).
- **언어**: 한국어와 영어. `~/.config/dusktty/lang/<코드>.json`으로 언어팩 추가.

## 설치

맥은 소스에서 빌드합니다. Rust와 [Zig](https://ziglang.org) 0.17이 필요합니다.
libghostty는 아직 완성된 라이브러리로 배포되지 않아서, 빌드할 때 Ghostty 소스(vt-1.0.2)를 받아 터미널 엔진
부분을 Zig로 컴파일합니다. 그래서 첫 빌드는 오래 걸립니다.

```sh
git clone https://github.com/hyunhonoh/dusktty && cd dusktty
scripts/bundle.sh                # target/release/dusktty.app → 응용 프로그램 폴더로 옮기기
```

**Windows는 미리보기입니다.** [Releases](https://github.com/hyunhonoh/dusktty/releases)에서 zip을 받아
`dusktty.exe`를 실행합니다(서명되지 않아 SmartScreen 경고가 뜸). 직접 빌드하려면 Windows에서 `cargo build --release`(WSL 중계까지 넣으려면 먼저 `sh scripts/wsl-relay.sh`).
기본 셸은 cmd이고, WSL은 팔레트(Ctrl+Shift+P)의 "새 탭: Ubuntu (WSL)"처럼 배포판마다 바로 열립니다(늘 WSL로 열려면
설정에 `command = wsl.exe ~`). WSL 칸은 Windows의 가상 콘솔(ConPTY)을 거치지 않고 dusktty.exe에 든 작은 중계
프로그램으로 WSL 안의 터미널에 바로 이어져, 키·마우스가 그대로 가고 분할한 칸은 같은 폴더에서 열립니다(처음 열 때
`%LOCALAPPDATA%\dusktty`에 꺼내 둡니다). 백신 등으로 중계를 못 띄우면 칸에 안내가 뜨고 예전처럼 Windows 콘솔로
열리고(설정 창에서 끌 수도 있음, `wsl-relay = false`), 이때 분할한 칸이 폴더를 따라가게 하려면 WSL의 `~/.bashrc`에
`PROMPT_COMMAND='printf "\e]7;file://%s%s\e\\" "$HOSTNAME" "$PWD"'`를 넣습니다. 내장 SSH(Ctrl+Shift+O)는 WSL 칸에서 열면 그 WSL 안의 `~/.ssh` 설정·키·known_hosts를,
아니면 Windows의 것을 씁니다(설정 창 "내장 SSH가 읽을 ~/.ssh", `ssh-config = auto`·`windows`·`wsl`).
WSL의 ssh-agent는 Windows에서 쓸 수 없어 암호 걸린 키는 접속할 때 묻습니다. 끝내기는 Ctrl+Shift+Q.

## 단축키

| 동작 | 맥 | Windows |
|---|---|---|
| 새 탭 / 새 창 | ⌘T / ⌘N | Ctrl+Shift+T / N |
| 오른쪽 / 아래 분할 | ⌘D / ⌘⇧D | Alt+Shift+= / - |
| 칸 닫기 | ⌘W | Ctrl+Shift+W |
| 명령 팔레트 | ⌘⇧P | Ctrl+Shift+P |
| 원격 접속 / 배치 열기 | ⌘⇧O / ⌘⇧L | Ctrl+Shift+O / L |
| 검색 | ⌘F | Ctrl+Shift+F |
| 모든 칸에 같이 입력 | ⌘⌥I | Ctrl+Shift+I |
| 이전 / 다음 프롬프트로 | ⌘↑ / ⌘↓ | Ctrl+Shift+PgUp / PgDn |
| 설정 | ⌘, | Ctrl+, |

전체 목록과 설계는 [DESIGN.md](DESIGN.md)에 있습니다.

## 설정

`~/.config/dusktty/config`. 형식은 Ghostty와 같고(`항목 = 값`), 설정 창에서도 바꿀 수 있습니다.

## 라이선스

MIT. 내장 테마는 [themes/LICENSE](themes/LICENSE), 함께 들어간 라이브러리는 [THIRD_PARTY_LICENSES.html](THIRD_PARTY_LICENSES.html).
