# dusktty 작업 안내 (에이전트용)

dusktty는 맥 우선, Windows 미리보기를 지원하는 터미널이다. 터미널 엔진은 libghostty-vt, 화면은 GPUI 0.2.2,
로컬 셸은 portable-pty, 원격은 내장 SSH(russh)로 붙는다. 설계와 동작 설명은 `DESIGN.md`가 기준이고,
사용자 안내는 `README.md`(한국어)와 `README.en.md`에 있다. 이 파일은 작업하는 방법과 지켜야 할 규칙을 모은다.

## 저장소 지도

- `src/`: 앱 코드. 모듈별 역할은 `DESIGN.md` §4. 칸(`term.rs`)은 뒷단을 모르고 `Cmd`/`Event`만 주고받는다(`backend.rs`).
- `vendor/gpui/`: GPUI 0.2.2 사본. `Cargo.toml`의 `[patch.crates-io]`로 쓴다. 고친 곳은 `dusktty:` 주석으로 표시돼 있다.
  - `src/window.rs`: `PRESENT_AFTER_INPUT`(입력 뒤 1초 동안 매 프레임 그리는 규칙을 끄는 스위치), `FRAMES_PRESENTED`(실제로 그린 프레임 수).
    그래픽카드 없는 Windows(WARP)에서 CPU를 덜 쓰려고 넣었다(`src/gpu.rs`, `src/keyboard.rs`).
  - `src/platform/mac/metal_atlas.rs`, `src/platform/windows/directx_atlas.rs`: 아틀라스 타일을 지울 때 자리를 돌려준다(그림 기능).
- `lang/ko.json`, `lang/en.json`: 화면 문구. 문구를 추가하면 두 파일 모두에 넣는다.
- `themes/`: 테마(따로 라이선스 `themes/LICENSE`).
- `shell-integration/zsh/`: 프롬프트 위치를 알리는 zsh 통합(OSC 133).
- `wsl-relay/`: WSL 칸을 ConPTY 없이 잇는 리눅스 중계 `dusktty-wsl`(musl 정적). `scripts/wsl-relay.sh`로 `wsl-relay/dist/`에 만들면 Windows exe에 들어간다.
- `scripts/bundle.sh`: 맥 앱 묶기. `scripts/licenses/`: 제3자 고지 생성 틀.
- `.github/workflows/windows.yml`: Windows 빌드(수동 실행 `workflow_dispatch`만, push로는 안 돈다).

## 빌드와 실행

- 필요: Rust, Zig 0.17(libghostty-vt를 Ghostty 소스 vt-1.0.2에서 Zig로 빌드한다. 첫 빌드는 오래 걸린다).
- 개발 빌드: `cargo build`. 맥 앱: `scripts/bundle.sh [debug|release]` → `target/<profile>/dusktty.app`.
  - 키체인에 Developer ID가 있으면 그것으로 서명하고(`DUSKTTY_SIGN_IDENTITY`로 바꿀 수 있음), 없으면 ad hoc 서명한다.
    ad hoc이면 macOS가 빌드마다 다른 앱으로 보고 백그라운드 실행·화면 기록 허락을 다시 묻는다. 이 동작은 의도된 것이니 되돌리지 않는다.
- 설치(맥): 앱을 끄고 `/Applications/dusktty.app`을 새로 만든 앱으로 바꾼다.
- 검사: `cargo test`, `cargo clippy --all-targets`(경고 없이 유지). `cargo fmt`는 쓰지 않는다(지금 코드가 rustfmt 형식이 아니라서 전체가 바뀐다).
- 맥에서 Windows 컴파일만 확인하기:
  `DOCS_RS=1 CC_x86_64_pc_windows_msvc=<zig cc 래퍼> AR_x86_64_pc_windows_msvc=<zig lib 래퍼> cargo check --target x86_64-pc-windows-msvc`
  - `DOCS_RS=1`은 libghostty 네이티브 빌드를 건너뛰게 한다. 래퍼는 cargo가 넘기는 `--target=…` 인자를 빼고 `zig cc -target x86_64-windows-gnu …`를 부르는 것(헤더는 zig의 mingw 것을 쓴다. `windows-msvc`로 하면 `windows.h`를 못 찾는다)과 `zig lib "$@"`.
  - debug check만 의미가 있다(release에서는 DOCS_RS 때문에 셰이더 파일이 없어 실패한다).

## 시험할 때 규칙

- 사용자의 실제 설정·세션을 건드리지 않는다. 시험 실행은 격리한 `HOME`, `XDG_CONFIG_HOME`으로 한다
  (설정은 `~/.config/dusktty/config`, 세션은 맥 `~/Library/Application Support/dusktty/session.json`이라 HOME을 바꾸면 함께 격리된다.
  Windows는 `%LOCALAPPDATA%\dusktty\session.json`이라 `LOCALAPPDATA`도 따로 지정한다).
- herdr가 관련된 시험은 `HERDR_*` 환경 변수를 **모두** 지운다. 특히 `HERDR_SOCKET_PATH`가 남아 있으면 HOME을 바꿔도
  사용자의 실제 herdr 서버에 붙는다(실제로 서버를 멈춰 모든 칸이 죽은 사고가 있었다). 사용자의 herdr 서버에 붙거나 멈추지 않는다.
- 화면 캡처는 시험으로 띄운 프로세스(PID)의 창만 한다. 사용자가 쓰고 있는 dusktty 창을 캡처하거나 읽지 않는다.
- 키보드·마우스를 움직이는 시험은 먼저 사용자에게 알린다.
- 합성 키 이벤트(CGEventPostToPid, HID 이벤트)는 한글 입력기를 거치지 않는다. IME·한글 조합은 사용자가 직접 입력해서 확인한다.
- Windows 실제 동작은 Windows 기기나 VM에서 본다(그래픽카드 없는 환경 = WARP 경로).

## 릴리스 절차

릴리스 전에는 **항상** 세 축으로 나눠 점검한다: (1) 코드 버그, (2) 출시·보안·라이선스·배포물, (3) UX.
점검 결과를 직접 재현·검증하고 고친 뒤, 결과를 사용자에게 보고하고 **승인받은 다음** 푸시·릴리스한다.

1. 버전 올리기: `Cargo.toml`, `Cargo.lock`(dusktty 항목), `THIRD_PARTY_LICENSES.html`.
   의존성이 바뀌었으면 고지를 다시 만든다:
   `cargo about generate -c scripts/licenses/about.toml scripts/licenses/about.hbs -o THIRD_PARTY_LICENSES.html`
2. 바뀐 동작을 `README.md`, `README.en.md`, `DESIGN.md`에 반영한다.
3. 커밋은 이력을 쌓는 방식(`git push origin HEAD:main`). 강제 푸시하지 않는다. 같은 저장소에 다른 세션도 커밋하므로
   커밋 전에 `git status`, `git log`를 확인한다.
4. Windows 빌드: Actions의 "Windows build"를 수동 실행한다. 결과물 `dusktty-windows`(exe + `LICENSE`, `THIRD_PARTY_LICENSES.html`,
   `THEMES_LICENSE`)를 받아 `dusktty-<버전>-windows-x64.zip`으로 묶는다.
   Actions 결과물은 공개 저장소에서도 로그인해야 받을 수 있으므로 배포는 Releases로 한다.
5. `gh release create v<버전> --target <전체 커밋 SHA>`(짧은 SHA는 안 됨). 노트는 한국어 단락, 영어 단락,
   마지막 줄에 `SHA-256 (<zip 이름>): <해시>`. 바뀐 것만 짧게 쓴다.

## 공개 저장소 규칙

- 저장소에 일하는 곳의 이름·서버·내부 구조, 개인 기기·VM 이름 같은 개인 흔적을 넣지 않는다.
  옛 SSH 서버 지원은 "옛 알고리즘 지원"으로만 설명한다. 시험 이름은 `node1`, `lab` 같은 일반 이름을 쓴다.
- 비밀번호(`-pw` 값 등)와 비밀 값은 출력하거나 로그에 남기지 않는다.
- 이름에 "ghostty"를 쓰지 않는다(상표).
- 커밋 작성자는 `hyunhonoh <6688711+hyunhonoh@users.noreply.github.com>`.

## 결정해 둔 것 (다시 파지 않는다)

- **Dock의 "백그라운드에서 실행 중" 표시**: dusktty 버그가 아니다. herdr 서버는 그것을 처음 띄운 앱의 coalition에 남기 때문에
  그 앱이 표시를 떠안는다(Ghostty에서 띄우면 Ghostty가 똑같이 남는다). LaunchAgent로 분리하는 방법은 쓰지 않기로 했다.
- **`-e`로 띄운 실행**은 세션(`session.json`)을 저장하지도 지우지도 않는다. 창을 기억하게 하려면 설정 `command`를 쓴다.
- **원격 칸의 새 창(⌘N)**은 이 PC 셸에서, 새 탭·분할은 같은 서버로 연다. 접속 5초 안에 끝나면 칸을 남긴다(Enter로 다시 접속).
- **그래픽카드 없는 Windows**: 다시 그리기를 초당 30회로 제한한다. 더 낮추지 않는다.
- **WSL 칸**은 ConPTY 대신 중계로 붙는다(ConPTY가 kitty 키를 버려서). ConPTY 칸은 legacy 키 인코딩을 쓴다.
  셸 프롬프트에 OSC 7을 넣으라고 요구하는 방식은 쓰지 않는다.

## GPUI 0.3.0 업그레이드 (보류 중)

로컬 브랜치 `gpui-0.3`에 이식해 두었다(푸시 안 함). 다음 GPUI 버전이 나오면 이 브랜치로 다시 시험한다.

- 0.3.0에서 바뀐 것: 플랫폼이 `gpui_platform` 크레이트로 분리, `gpui_platform::application().run(...)`, `open_window`가 비동기
  (`Task<Result<WindowHandle>>`), `focus(…, cx)`, `Menu { disabled }`, `ScrollEvent`/`on_scroll`, `paint_image`·`ShapedLine::paint` 인자 추가,
  `IntoElement`는 일괄 구현. 프레임은 CADisplayLink로 필요할 때만 그리고, 입력 뒤 그리기와 아틀라스 해제는 원본에 들어가서
  `vendor/gpui` 패치가 필요 없어진다(`[patch.crates-io]` 제거).
- `gpui_platform`에 `font-kit` 기능이 꼭 필요하다(없으면 글자가 하나도 안 그려진다). `runtime_shaders`도 켠다.
- 맥에서 Windows check를 하려면 가짜 `llvm-rc`가 PATH에 있어야 한다(0.3.0의 build.rs가 TARGET 기준으로 리소스를 컴파일한다).
- **막힌 이유**: 맥에서 한글 조합 중인 글자가 바로 그려지지 않는다. 대부분 2~3ms 안에 그려지지만 가끔 0.2~0.6초 늦거나,
  다음 키나 커서 깜빡임 때까지 안 그려진다. 지울 때 지워지는 글자가 안 보이고 Enter를 치면 보인다.
  `window.on_next_frame`으로 다시 그리기, 작업에서 `notify`, 1초 동안 프레임 유지 세 가지 우회는 모두 효과가 없었다.
  GPUI 0.3.0의 프레임 예약(창이 더러워졌다고 표시되지 않거나 깨어나지 않음) 쪽이 의심되지만 원인은 못 찾았다.
- 0.3.0의 새 기능(나중에 쓸 만한 것): 시스템 알림 `show_system_notification`, `request_attention`(Dock 튀기기), AccessKit 접근성,
  `focus_visible`, 팝오버, `NativeView`, 저전력·발열 모드에 따른 프레임 조절.

## 남은 일 후보

- `DESIGN.md` §11, §12 참고.
- SSH 칸에서 그림 붙여넣기: 끌어 놓아 올린 뒤 원격 경로를 입력해 주기, ⌘V로 그림을 올리고 경로 입력하기(제안만 했고 정하지 않음).
- 선·블록 문자 남은 것: 둥근 모서리(╭╮가 지금은 각짐), 점자 ⣿ 줄 사이 틈, 파워라인 삼각형 높이.
- libghostty-rs가 vt-1.0.2용 정식 릴리스를 내면 git 커밋 고정을 버전 번호로 바꾼다.
- Windows: 셸 고르기(PowerShell·Git Bash), 코드 서명(오픈소스 무료 서명 서비스), ConPTY 칸 Shift+Enter.
