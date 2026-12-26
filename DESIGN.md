# dusktty 설계

맥 우선 터미널, Windows도 지원한다(미리보기, 10-4장). 글자 처리는 libghostty-vt, 화면은 GPUI, 셸은 로컬 PTY나 내장 SSH.
Ghostty의 설정과 테마를 그대로 읽는다.

## 1. 목표

쓰는 방식은 두 가지다.

1. **칸 하나에 herdr(터미널 멀티플렉서)를 띄워 쓴다.** 분할은 herdr가 한다. 터미널은 herdr가 쓰는 기능
   (마우스, 트루컬러, 대체 화면, 붙여넣기 모드 등)을 빠짐없이 처리하면 된다.
2. **빈 창을 직접 나눠 셸 여러 개를 쓴다.** 4분할 같은 배치. 분할, 크기 조절, 배치 저장은 터미널이 한다.

v1에 넣을 것:

- 로컬 셸, 탭, 분할(크기 조절 포함), 새 창
- 명령 팔레트, 스크롤백 검색, 설정 창
- Ghostty 설정·테마 호환
- 배치 저장과 다음 실행 때 복원
- 원격 접속: 내장 SSH (10장)
- 명령줄: `-e 명령`, `--항목=값`, PuTTY 방식 주소 (아래)

## 2. 하지 않는 것 (지금은)

- **실행 중인 프로그램 복원**: 배치와 작업 폴더만 복원한다. 프로그램 상태는 herdr/tmux의 몫이다.
- 플러그인, 설정 동기화, 업데이트 확인 같은 외부 통신.

## 명령줄

| 형태 | 뜻 |
|---|---|
| `dusktty -e 명령 인자…` | 첫 칸이 셸 대신 그 명령을 실행한다(Ghostty와 같음). 뒤의 인자는 모두 명령의 것. |
| `dusktty --font-size=16` | 설정 파일의 어느 항목이든 이번 실행에만 바꾼다. 설정 파일 위에 적용. |
| `dusktty [-l 사용자] [-pw 비밀번호] [-P 포트] [사용자@]호스트` | PuTTY 방식 주소. 첫 칸이 내장 SSH로 붙는다. 호스트는 `~/.ssh/config` 이름이어도 된다(`-P`가 없으면 그 설정의 포트). `-pw`는 메모리에만 두고 먼저 써 본다. 배치·세션 파일, 화면, 로그 어디에도 남기지 않는다. |

설정 파일을 하나도 찾지 못하면 내장 Catppuccin Mocha 테마로 어둡게 시작한다.

## 3. 구성

| 부분 | 선택 | 비고 |
|---|---|---|
| 터미널 상태 | `libghostty-vt` 1.0.2 (Ghostty 태그 `vt-1.0.2`) | Rust 바인딩(uzaaft/libghostty-rs)은 1.0.2용 정식 릴리스가 없어 그 커밋에 고정. 개발 빌드에서도 libghostty는 최적화해서 빌드한다(디버그 빌드는 줄마다 페이지 검사를 돌아 출력을 못 따라감). |
| 화면·입력 | `gpui = 0.2.2` | |
| 로컬 셸 | `portable-pty 0.9` (wezterm, MIT) | 맥 openpty, Windows ConPTY |
| 원격 | `russh 0.65.4` (crates.io 그대로, `ring`·`dsa`) | 내장 SSH. 옛 서버 호환: ssh-dss 호스트 키, SHA-1 Diffie-Hellman(group1·group14·그룹 교환), AES-CBC·3DES, hmac-sha1(PuTTY와 같은 목록)을 **맨 뒤**에 둔다. 새 방식을 아는 서버와는 새 방식으로 붙는다. 그룹 교환은 2048~8192비트(russh 기본 최소 3072는 2048까지만 가진 서버에서 실패). DSA 호스트 키와 2048비트 그룹만 가진 옛 서버로 접속 확인. |
| 비동기 | `tokio` | 로컬 셸은 칸마다 읽기·쓰기 스레드, SSH는 tokio 런타임(작업 스레드 2개). 칸은 tokio 채널을 GPUI 실행기에서 await한다(런타임 불필요). 읽기 스레드는 `blocking_send`. |

## 4. 모듈

```
src/
  main.rs       앱 시작, 메뉴, 창 열기
  cli.rs        명령줄 (-e, --항목=값, PuTTY 방식 주소 → args.rs)
  backend.rs    Event / Cmd / Size  (로컬 셸과 SSH가 같이 따르는 약속)
  pty.rs        로컬 셸 뒷단
  ssh.rs        SSH 뒷단
  hosts.rs      ~/.ssh/config, known_hosts 읽기
  tunnel.rs     ProxyJump, LocalForward, DynamicForward(SOCKS5)
  transfer.rs   SFTP 올리기·받기
  term.rs       칸 하나: 그리기, 키·마우스, IME, 선택, 검색, 링크
  boxes.rs      선·블록 문자(─│┌╔═█▄░ 등)를 글꼴 대신 칸을 채우는 사각형으로 (줄 높이가 글꼴보다 커도 선이 이어짐,
                같은 문자가 이어지면 사각형 하나, 둥근 모서리는 각지게, 대각선과 밑줄·취소선 붙은 선은 글꼴에 맡김)
  images.rs     프로그램이 보낸 그림(kitty 그래픽)을 GPUI 텍스처로
  echo.rs       안쪽 프로그램(ssh 안의 ssh, 컨테이너, 원격 herdr)이 죽어 마우스 보고가 셸에 글자로 찍히는 것을 알아채고 끄기
  integration.rs  셸 통합: zsh가 프롬프트 위치를 알리게(OSC 133) shell-integration/zsh/.zshenv를 끼움
  keys.rs       키 인코딩
  links.rs      글자 속 주소 찾기
  workspace.rs  창 하나: 탭, 분할 트리, 단축키, 알림 표시
  config.rs     설정 읽기·쓰기, 테마 (ghostty_keys.rs = Ghostty가 아는 키 목록)
  fonts.rs      글꼴 목록
  input.rs      한 줄 입력칸 (팔레트·검색·설정이 같이 씀)
  palette.rs    명령 팔레트
  settings.rs   설정 창
  layout.rs     배치 저장·복원
  ui.rs         색 체계
  lang.rs       화면 언어 (lang/*.json)
  alert.rs      Dock 튀기기, 알림 센터
  secure.rs     보안 키보드 입력
  log.rs        앱 로그
  gpu.rs        그래픽카드 없을 때 덜 그리기 (Windows)
  wsl.rs        WSL 배포판·탭, WSL의 ~/.ssh (Windows)
  relay.rs      WSL 칸을 ConPTY 없이 잇는 중계(wsl-relay/의 dusktty-wsl)와의 틀
  keyboard.rs   시작할 때 영문, Windows 창 메시지(한/영 키, 조합, 프레임 간격)
```

칸(`term.rs`)은 뒷단이 무엇인지 모른다. `Cmd`를 보내고 `Event`를 받기만 한다.

```
Cmd:   Input(bytes) | Resize(Size)
Event: Output(bytes) | Notice(text) | Prompt(text, echo, reply) | Exited | Closed(reason)
       | Disconnected(reason)   원격: 연결이 끊김. Enter로 다시 접속
       | ProgramEnded           로컬: 셸 앞의 프로그램이 끝남
```

## 5. 로컬 셸 (`pty.rs`)

- **시작**: `$SHELL`을 로그인 셸로(`-l`) 띄운다. 작업 폴더는 홈, 또는 새 분할이면 이웃 칸의 현재 폴더(Windows는 늘 홈: cmd는 폴더를 알리지 않는다. WSL 셸 칸은 중계가 알린 폴더(ConPTY로 열렸으면 OSC 7)를 `wsl.exe --cd`로 넘긴다, 10-4).
- **환경 변수**: `TERM=xterm-256color`(설정 `term`으로 바꿀 수 있음), `COLORTERM=truecolor`,
  `TERM_PROGRAM=dusktty`, `TERM_PROGRAM_VERSION`. `xterm-ghostty`는 쓰지 않는다. Ghostty와 똑같이
  동작한다고 보장할 수 없어서다. 맥의 기본 셸이 zsh면 셸 통합(6장 명령 단위 이동)을 위해 시작할 때만 `ZDOTDIR`을
  dusktty 상태 폴더로 두고(원래 값은 `DUSKTTY_ZDOTDIR`), 그곳 `.zshenv`가 바로 되돌린다. 셸 안에서는 둘 다 원래대로다.
- **읽기**: `portable-pty`의 읽기는 블로킹이라 칸마다 스레드 하나가 읽어 채널로 보낸다(`blocking_send`).
  **채널은 크기 제한을 둔다.** 출력이 쏟아지면(`cat` 큰 파일) 읽기 스레드가 멈추고, 그러면 셸도
  PTY에서 막혀 메모리가 늘지 않는다.
- **한 프레임에 처리할 양**: 크기 제한만으로는 화면이 멈추는 걸 못 막는다. 쌓인 출력을 한 프레임에
  전부 libghostty에 넣으면 그 프레임이 길어진다. 칸은 프레임마다 정해진 바이트(시작값 256KB) 또는
  시간(시작값 8ms) 안에서만 처리하고, 남은 것은 다음 프레임으로 넘긴다. 키 입력과 단축키는 출력
  처리를 기다리지 않는다. SSH 칸도 같은 규칙을 따른다.
- **쓰기**: 모든 입력은 칸마다 있는 쓰기 스레드로 넘긴다. UI는 채널에 넣기만 한다. 셸이 출력에서
  막혀 PTY 입력 버퍼까지 차면 바로 쓰는 쪽이 멈추기 때문에, 크기와 상관없이 UI에서 직접 쓰지 않는다.
- **크기**: `Resize`가 오면 `master.resize()`.
- **종료**: 셸이 끝나면 `Exited`, 칸이 닫힌다(Ghostty와 같음). 예외는 **배치나 `command`로 명령을
  지정해 띄운 칸**뿐이다. 이런 칸이 5초 안에 0이 아닌 코드로 끝나면 `Closed(이유)`로 칸을 남겨 무엇이
  잘못됐는지 보여 준다. 그냥 셸 칸에는 적용하지 않는다. Ctrl+D로 끝낸 셸의 종료 코드는 마지막 명령의
  결과라서, 명령이 실패한 직후 닫으면 칸이 의도와 달리 남기 때문이다.
- **칸을 닫거나 dusktty를 끌 때**: 셸만이 아니라 앞에 있는 프로그램의 프로세스 그룹과 셸의 프로세스 그룹에 SIGHUP을
  보낸다. 셸 하나에만 보내면 스크립트(`sh -c`)가 띄운 프로그램이 살아남고, macOS는 그 프로그램을 띄운
  dusktty를 "종료했지만 딸린 것이 남음"으로 쳐서 Dock에 "백그라운드에서 실행 중"으로 보인다. 끌 때는 칸을 닫는 스레드가
  돌 틈이 없어서, 살아 있는 셸 목록(`pty::LIVE`)을 `on_app_quit`에서 한꺼번에 끊는다. SIGHUP을 무시하는
  프로그램(`nohup`)과 터미널을 떠난 프로그램(`disown`, herdr·tmux 서버)은 남는다. 그런 서버가 도는 동안은 Ghostty도
  똑같이 Dock에 남는다. 터미널의 세션이 아직 그 셸 것일 때(`tcgetsid`)만 보낸다. 셸이 이미 끝났으면 시스템이 앞의
  프로그램을 이미 끊었고, 셸의 번호는 다른 프로그램이 다시 받았을 수 있어서다(실패한 명령의 칸처럼 셸이 끝나고도 칸이
  남는 경우).
- **프로그램이 남긴 모드 정리**: 셸 아래에서 돌던 프로그램이 끝나고 셸이 다시 앞에 나오면
  (터미널의 전면 프로세스 그룹이 셸로 돌아오면) 그 프로그램이 켜 두었을 모드를 끈다: 마우스 보고,
  포커스 보고, 동기화 출력, 대체 화면, 숨긴 커서, 응용 커서키·키패드, Kitty 키보드 플래그.
  ssh가 비정상으로 끊겨 원격 herdr/tmux가 끄지 못하고 간 경우, 마우스를 움직일 때마다 `49M35;50M`
  같은 글자가 찍히고 키가 안 먹는 문제를 막는다. 정상 종료한 프로그램은 이미 다 끄고 나가므로
  영향이 없다. 붙여넣기 모드는 셸이 스스로 켜므로 건드리지 않는다.
  `modifyOtherKeys`도 끈다(남으면 Ctrl+C가 `ESC[27;5;99~`로 나가 안 먹는다). 대체 화면이나 마우스 보고를 남긴 것, 곧 죽은
  프로그램이면 스크롤 영역(tmux가 남기면 셸이 화면 위 몇 줄에 갇힌다)·원점 모드·좌우 여백·삽입 모드·줄바꿈 끔·선 문자
  집합도 되돌린다. 커서 자리는 그대로 둔다. 정상 종료 때는 하지 않는다(`tput rmam`처럼 일부러 바꾼 것을 지킨다).
- **안쪽 프로그램이 남긴 모드 정리**(`echo.rs`): ssh 안의 ssh처럼 안쪽 프로그램만 죽으면 앞 프로세스는 여전히 바깥 ssh라
  위 방법으로는 모른다(내장 SSH 칸은 앞 프로세스를 볼 수 없어 이 방법뿐이다). 보낸 마우스 보고(`ESC[<35;40;35M`)가 3초 안에
  글자(`35;40;35M`)로 되돌아오면 셸이 받고 있다는 뜻이므로 위의 모드를 끈다. 대체 화면은 그대로 둔다(셸이 이미 그 위에
  프롬프트를 그렸다). 되돌아온 글자로 치는 것은 보고를 보낸 뒤에 나왔고 커서 바로 왼쪽에서 끝나는 것뿐이다(더 긴 숫자의
  끝은 제외). 셸의 에코는 커서에서 끝나지만, 프로그램이 화면 어딘가에 같은 글자를 그린 것(이 파일의 diff 등)은 그렇지 않다.
  알아채기 전에 이미 찍힌 글자는 남는다.
  ssh가 끝났다는 줄(`Connection to … closed.`, `client_loop: send disconnect`)이 보이면 버튼 없는 다음 이동 보고 하나만 보내
  확인하고, 1초 동안 다른 이동 보고는 버린다(누름·끌기·휠은 그대로 보내고 확인을 그만둔다). 그 보고가 커서 앞에 글자로
  찍히면 그만큼 백스페이스(DEL)로 지운다(줄 편집 없는 셸이 `^[[<…`로 보여 주면 그 세 글자도). 1초 안에 답이 없으면
  살아 있는 프로그램(tmux 칸 안에서 끝난 ssh)으로 보고 다시 보내기 시작한다. 이 줄만 보고 끄지는 않는다.
- **손으로 되돌리기**: 위 두 방법이 놓쳤을 때 편집 메뉴·팔레트의 "터미널 상태 되돌리기"로 같은 모드를 끄고 대체 화면에서도 나온다.
  이때 커서가 있던 줄(프롬프트와 치던 글자)을 보통 화면의 새 줄에 옮겨 적는다. 셸에는 아무것도 보내지 않고 스크롤백도 그대로다.
  살아 있는 전체 화면 프로그램에 쓰면 그 프로그램의 마우스·키가 어긋난다. 끊김이 의심될 때 칸에 버튼을 띄우는 방식은
  tmux 안에서 ssh를 정상 종료해도 뜨므로 쓰지 않는다.
- **현재 폴더**: 셸 통합 없이 맥의 `proc_pidinfo(PROC_PIDVNODEPATHINFO)`로 셸 프로세스의 현재 폴더를
  읽는다. 새 분할과 배치 저장에 쓴다. 읽을 수 없을 때만 OSC 7을 쓴다. 셸은 OSC 7을 프롬프트 때만
  보내서, `cd 폴더; 긴 명령`을 실행하는 동안에는 옛 폴더를 가리키기 때문이다.
  이 값은 셸 프로세스의 폴더다. herdr를 띄운 칸에서는 herdr를 시작한 폴더만 나오므로, 그 칸에서
  분할한 새 칸이 herdr 안에서 옮겨 간 폴더를 이어받지는 않는다.

## 6. 화면 구성과 단축키

Ghostty 기본 단축키를 따른다. 손에 익은 것이 그대로 통하게 하기 위해서다.

| 동작 | 키 |
|---|---|
| 새 탭 / 새 창 | `Cmd+T` / `Cmd+N` |
| 오른쪽 분할 / 아래 분할 | `Cmd+D` / `Cmd+Shift+D` |
| 칸 닫기 | `Cmd+W` (프로그램이 돌거나 원격이면 묻는다, `confirm-close-surface`) |
| 칸 이동 | `Cmd+[` `Cmd+]`, `Cmd+Opt+방향키` |
| 탭 이동 | `Cmd+1`…`Cmd+9`, `Cmd+Shift+[` `]` |
| 명령 팔레트 | `Cmd+Shift+P` |
| 원격 접속 / 배치 열기 | `Cmd+Shift+O` / `Cmd+Shift+L` |
| 검색 | `Cmd+F` (↑·Enter는 위쪽 이전 결과, ↓·Shift+Enter는 아래쪽) |
| 화면 지우기 | `Cmd+K` (화면과 스크롤백, 셸에 Ctrl+L) |
| 터미널 상태 되돌리기 | 기본 키 없음(편집 메뉴·팔레트, `keybind`의 `reset`) |
| 설정 | `Cmd+,` |
| 글꼴 크기 | `Cmd+=` `Cmd+-` `Cmd+0` (설정이 바뀌어도 유지) |
| 숨기기 / 최소화 | `Cmd+H` `Opt+Cmd+H` / `Cmd+M` |
| 전체 선택 | `Cmd+A` (화면과 스크롤백, `Cmd+C`로 복사) |
| 칸 크게 보기 | `Cmd+Shift+Enter` (분할된 탭에서 지금 칸만 탭 전체로, 다시 누르면 원래대로. 칸을 옮기거나 분할하면 풀린다) |
| 전체 화면 | `Ctrl+Cmd+F` |
| 모든 칸에 같이 입력 | `Cmd+Opt+I` (켜고 끄기, iTerm2와 같음. Ghostty에서는 인스펙터 키) |
| 이전 / 다음 프롬프트로 | `Cmd+↑` / `Cmd+↓` |

- **Windows**는 Windows Terminal 방식: `Ctrl+Shift+` T(새 탭) N(새 창) W(칸 닫기) P(팔레트) F(검색) K(지우기) A(전체 선택)
  O(원격) L(배치) `[` `]`(칸 이동) Enter(칸 크게) I(모든 칸에 같이 입력) PgUp·PgDn(이전·다음 프롬프트), `Alt+Shift+=` / `-`(오른쪽·아래 분할), `Alt+방향키`(칸 이동),
  `Ctrl+Alt+1…9`(탭), `Ctrl+,`(설정), `Ctrl+=` `-` `0`(글꼴 크기), `F11`(전체 화면), `Ctrl+Shift+Q`(끝내기, 맥의 `Cmd+Q`처럼 묻지 않고 세션을 저장).
- **탭**: 탭 줄에서 끌어 순서를 바꾼다. 탭을 두 번 누르거나 팔레트 "탭 이름 바꾸기"로 이름을 정한다(비우면 프로그램 제목으로
  돌아감). 정한 이름은 배치·세션에 저장된다(`names`).
- **시작할 때 영문 입력**: dusktty를 열면 한 번 영문 자판으로 바꾼다(명령줄이 한글로 시작할 일은 없으므로). 맥은 마지막으로 쓴
  영문 입력 소스(ABC 등)로, Windows는 창의 IME를 영문 모드로. 그 뒤로는 건드리지 않는다. `start-in-english = false`나 설정 창에서 끈다.
- **분할 크기 조절**: 칸 사이 경계선을 끌어서. 비율은 분할 노드에 저장한다(배치 저장에 필요).
  GPUI의 `on_drag` / `on_drag_move`를 쓴다.
- **입력 칸 표시**: 입력받지 않는 칸을 살짝 어둡게.
- **모든 칸에 같이 입력** (iTerm2의 Broadcast Input): 켜면 지금 탭의 모든 칸에 강조색 테두리, 탭 이름 앞에 `⇉`. 한 칸에서 친
  것이 탭의 다른 칸에도 간다. 키는 칸마다 그 칸의 프로그램에 맞게 다시 인코딩한다(vim의 화살표와 셸의 화살표가 다름).
  확정된 글자(한글 포함), 붙여넣기, `keybind`의 `text:`도 간다. 붙여넣기는 어느 칸에서든 바로 실행될 수 있는 글(줄바꿈 등,
  `paste::is_safe`)이면 친 칸에서 한 번 묻는다: 친 칸이 괄호 붙여넣기를 받아도 다른 칸의 프로그램은 아닐 수 있다.
  마우스는 칸마다 위치가 달라 보내지 않는다. 칸 크게 보기 중에는 보이지 않는 칸에 넣지 않는다.
  dusktty가 직접 받는 비밀번호(내장 SSH 로그인) 칸에는 넣지 않는다. 이 컴퓨터의 프로그램이 비밀번호를 묻는 중(에코 꺼짐,
  로컬 `sudo` 등)이면 그 칸에서 친 것은 같이 비밀번호를 묻는 칸에만 간다(다른 칸의 명령줄에 글자로 찍히지 않게).
  원격 서버의 `sudo`처럼 서버가 묻는 비밀번호는 묻는지 알 수 없으므로, 이미 풀린 칸에는 글자로 찍힐 수 있다.
  켜면 알림에 끄는 키를 함께 보이고, 창 제목에도 `⇉`(탭 줄이 숨은 Windows 한 탭에서도 보이게).
  탭마다 따로이고, 켠 탭에서 분할한 칸도 같이 받는다. 저장하지 않는다.
- **명령 단위 이동**: 셸이 프롬프트 위치를 알리면(OSC 133) `Cmd+↑`/`Cmd+↓`로 스크롤백을 이전·다음 프롬프트로 옮긴다(libghostty
  `ScrollViewport::DeltaPrompt`). 이 맥의 zsh 칸은 dusktty가 알아서 알리게 한다(셸 통합): `ZDOTDIR`을 dusktty 상태 폴더의
  `shell-integration/zsh`로 두고 시작하면, 그곳 `.zshenv`가 원래 `ZDOTDIR`을 되돌리고 사용자의 `.zshenv`를 읽은 뒤 첫 프롬프트에서
  훅을 단다. precmd 훅이 `133;A`(그다음 프롬프트가 그려짐), zle `line-init`이 `133;B`, preexec이 `133;C`, 다음 precmd가
  `133;D;종료코드`를 직접 찍는다. PS1에 넣지 않아 테마가 PS1을 매번 새로 써도(powerlevel10k 등) 표시가 남는다.
  기본 셸(`$SHELL`)로 여는 칸만(`command`로 정한 셸·SSH·WSL·Windows 칸은 아님).
  `shell-integration = none`이면 하지 않는다. bash, 원격 서버, herdr 안의 셸은 셸이 직접 알려야 한다. 그쪽에 프롬프트가 없으면
  한 쪽씩 스크롤한다(Windows Terminal의 `Ctrl+Shift+PgUp`처럼, 셸 통합이 없는 Windows 칸에서는 늘 이렇게). 대체 화면에서는 키를 프로그램에 넘긴다.
- **그림** (kitty 그래픽 프로토콜, `kitten icat`, yazi 미리보기 등): libghostty가 그림을 보관하고 칸 위치·크기·겹침 순서를 알려 주면
  (`ImageIterator`), 그림마다 BGRA 텍스처를 하나 만들어 글자 아래나 위에 그린다. 그림의 일부만 놓으면(source 영역) 텍스처를
  자르지 않고 그 부분만 보이게 잘라 그린다(같은 그림을 여러 조각으로 놓아도 텍스처는 하나). 목록은 libghostty의 세대 값이
  바뀔 때만 다시 읽는다. 화면에서 사라진 텍스처는 다시 스크롤해 올 때를 위해 64MB까지 최근 것부터 두고, 지워졌거나 바뀐
  그림의 것과 넘친 것은 창에서 내린다. GPUI 아틀라스는 내린 텍스처의 자리를 돌려주지 않아서(`remove`가 개수만 셈)
  `vendor/gpui`의 Metal·DirectX 아틀라스가 그 자리를 비우게 고쳤다. PNG는 png 크레이트로 푼다. 움직이는 그림은 화면에 그림이
  있을 때만 다음 프레임 시각에 맞춰 다시 그린다(스크롤해 안 보이면 멈춤). PNG 풀기는 출력을 읽는 UI 스레드에서 하므로 큰 그림
  (4K PNG 약 65ms)은 그동안 화면이 잠깐 멈춘다. libghostty 보관분과 별도로 화면의 그림만큼 BGRA 사본과 GPU 사본이 든다.
  파일·임시 파일·공유 메모리로 보내는 방식은 끈 채로 둔다(원격 프로그램이 이 맥의 파일을 읽지 못하게). 칸마다 화면별
  `image-storage-limit`(기본 320MB, Ghostty와 같음, 0이면 끔)까지. iTerm2 방식(OSC 1337)과 Sixel은 libghostty가 받지 않아 안 된다.
  Windows의 ConPTY 칸(cmd·PowerShell)은 ConPTY가 그림 신호를 버려 안 된다(WSL 중계·SSH 칸은 됨).
- 설정의 `keybind`로 바꿀 수 있다(8장).
- **붙여넣기 보호**: 줄바꿈이 든 글을 브래킷 붙여넣기를 쓰지 않는 프로그램에 붙여넣으면 미리보기와 함께 묻는다
  (Ghostty `clipboard-paste-protection`, 기본 켬, 설정 창에서 끌 수 있음). zsh처럼 브래킷 붙여넣기를 쓰면 묻지 않는다.

- **링크 열기**: `Cmd`를 누른 채 링크 위에 올리면 밑줄과 손가락 포인터, 클릭하면 연다. 프로그램이 붙인 OSC 8 링크가 먼저,
  없으면 줄 글자에서 `http(s)://`, `ftp://`, `file://`, `mailto:` 주소를 찾는다(줄바꿈으로 이어진 줄도 하나로).
  끝의 `.,;:!?`와 짝 없는 괄호는 뺀다. `file://`은 이 맥의 파일만 연다(원격 칸의 서버 경로는 열지 않음). 로그에는 주소 종류만 남긴다.
- **알림**: 벨이 울리거나 프로그램이 OSC 9 / OSC 777로 알림을 보내면, 그 칸이 앞에 보이지 않을 때 탭에 점(강조색)을 찍고
  창 제목 앞에 🔔, 다른 앱을 보고 있으면 Dock 아이콘이 한 번 튄다. OSC 알림은 맥 알림 센터에도 띄운다(`desktop-notifications`,
  처음 한 번 권한을 묻는다, `dusktty.app`으로 실행했을 때만). 뒤에 있는 탭에 새 출력이 오면 흐린 점. 탭을 보면 지워진다. 소리는 내지 않는다.
- **보안 키보드 입력**: 켜져 있는 동안 다른 프로그램이 키 입력을 엿볼 수 없다. dusktty 메뉴의 `Secure Keyboard Entry`로 직접 켜거나
  (체크 표시, 다음 실행에도 유지), 비밀번호를 묻는 동안 저절로 켜진다(`macos-auto-secure-input`, 기본 켬). 비밀번호를 묻는지는
  로컬 칸은 터미널이 글자를 되울리지 않으면서 줄 단위로 읽는지(`sudo`, `ssh`, `read -s`), 원격 칸은 dusktty가 직접 비밀번호를 받을 때로 본다.
  dusktty 창이 앞에 있을 때만 켜 두고, 켜져 있으면 제목 표시줄 오른쪽에 `🔒 보안 입력`. 원격 서버 안의 `sudo`나 herdr 안의 칸은 알 수 없다.

## 7. 명령 팔레트, 검색, 설정 창

GPUI 0.2.2에는 입력칸 위젯이 없다. 한 줄 입력칸(`input.rs`)을 직접 만들어 셋이 같이 쓴다.
GPUI의 `EntityInputHandler`로 IME(한글 조합)를 받는다. 터미널 칸도 같은 방식으로 한글을 받는다.

**명령 팔레트** (`Cmd+Shift+P`)

- 창 위쪽에 뜨는 입력칸과 목록. 글자를 치면 이름이 그 글자들을 순서대로 포함하는 명령만 남는다.
- 명령: 새 탭/창/분할, 칸 닫기, 칸 이동, 글꼴 크기, **테마 바꾸기**(목록에서 움직이면 바로 미리 보기,
  Esc로 되돌림), 배치 저장/불러오기, 설정 열기, 설정 다시 읽기, 설정 파일 열기.
- 각 명령 옆에 단축키를 보여 준다.

**검색** (`Cmd+F`)

- 칸 위쪽에 검색 막대. 스크롤백 전체에서 찾고, 찾은 곳을 모두 칠하고, Enter/Shift+Enter로 다음/이전.

**설정 창** (`Cmd+,`)

- 별도 창. 테마(미리 보기 포함), 글꼴, 글꼴 크기, 커서 모양, 선택 시 복사, 분할 어둡게 하기 등
  자주 바꾸는 것만 둔다. 나머지는 "설정 파일 열기" 버튼.
- **설정 파일이 원본이다.** 설정 창은 그 파일의 해당 줄을 고치거나 끝에 붙인다. 주석과 순서는 그대로 둔다.
- Ghostty 설정 파일은 읽기만 하고 절대 고치지 않는다.

## 8. Ghostty 호환

**설정 파일**

- 세 층을 차례로 덮어쓴다: **Ghostty 설정**(바탕) → **`~/.config/dusktty/config`** → **명령줄 `--항목=값`**.
  Ghostty 설정은 `~/Library/Application Support/com.mitchellh.ghostty/config(.ghostty)`,
  `~/.config/ghostty/config(.ghostty)` 중 처음 있는 것. dusktty 설정에 `ghostty-config = false`를 두면 빼고 읽는다.
  둘 다 없으면 내장 Catppuccin Mocha로 어둡게 시작한다.
- 층마다 글꼴은 그 층의 첫 `font-family`가 정한다(뒤의 것은 Ghostty처럼 대체 글꼴). 위층의 `theme`은 아래층에서
  직접 정한 색보다 우선한다.
- `config-file = 경로`: Ghostty와 같이 **그 줄이 있는 파일을 다 읽은 뒤** 읽는다. `?경로`는 없으면 넘기고,
  상대 경로는 그 파일 기준, 같은 파일을 두 번 읽지 않는다(순환 방지).
- 형식은 Ghostty와 같은 `key = value`. Ghostty 1.4.0이 아는 항목 211개(`ghostty_keys.rs`, `ghostty +show-config`로
  뽑음)와 옛 이름(`background-blur-radius`, `scrollback-limit`)은 쓰지 않더라도 조용히 넘기고, 둘 다 아닌 항목만
  "알 수 없는 설정"으로 알린다(오타 잡기).
- 설정 창과 팔레트의 테마 고르기는 **dusktty 설정 파일에만** 쓴다. 해당 줄을 고치거나 끝에 붙이고, 주석과 순서는
  그대로 둔다. Ghostty 설정 파일은 읽기만 한다. 저장하면 열린 모든 창이 바로 다시 적용한다.

**지원할 키 (v1)**

| 분류 | 키 |
|---|---|
| 색 | `theme`, `background`, `foreground`, `cursor-color`, `cursor-text`, `selection-background`, `selection-foreground`, `palette`, `minimum-contrast`(어두운 테마만 생각한 프로그램의 흰 글자가 밝은 테마에서 사라지지 않게, 3 정도) |
| 글꼴 | `font-family`, `font-size` |
| 커서·마우스 | `cursor-style`, `cursor-style-blink`, `mouse-hide-while-typing`, `copy-on-select`(마우스로 선택해 복사되면 창 아래에 "복사됨"을 1.2초, 누를 수 없어 클릭은 터미널로 감. 다른 알림이 떠 있으면 덮지 않음), `app-notifications`(`no-clipboard-copy`면 "복사됨"을 안 띄움, Ghostty와 같음) |
| 창 | `background-opacity`, `background-blur`, `window-padding-x`, `window-padding-y`, `window-padding-balance`, `confirm-close-surface` |
| 셸 | `term`, `scrollback-limit-bytes`/`-lines`, `working-directory`, `command`, `shell-integration`(`none`이면 끔), `image-storage-limit` |
| 키 | `keybind`: `text:`·`csi:`·`esc:`, `new_tab`, `new_window`, `new_split`, `goto_split`, `close_surface`, `next/previous_tab`, `goto_tab`, `increase/decrease/reset_font_size`, `reset`, `toggle_command_palette`, `start_search`, `copy_to_clipboard`, `paste_from_clipboard`, `jump_to_prompt:-1`·`:1`, `unbind`, `ignore`, dusktty 전용 `toggle_broadcast_input`. 그 밖의 동작과 키 순서(`ctrl+a>c`)는 넘긴다. 사용자가 다시 정한 키는 기본 단축키에서 빠진다. |

**테마**

- 찾는 순서: `~/.config/dusktty/themes/` → `~/.config/ghostty/themes/` →
  `/Applications/Ghostty.app/Contents/Resources/ghostty/themes/`(지금 819개) → 내장 테마 14종.
- Ghostty 앱이 있으면 그 테마를 그대로 쓴다. 내장 테마는 `themes/`에 라이선스 표기와 함께 둔다.
- `theme = light:A,dark:B`는 **맥 화면 모드를 따라 바꾼다.**
  GPUI의 창 모양 변경 알림으로 실행 중에도 바뀐다.
- 팔레트 테마 목록은 위 세 곳을 합친 이름 목록.

## 9. 배치 저장과 복원 (`layout.rs`)

- **저장 대상**: 창 → 탭 → 분할 트리(방향 `right`/`down`, 비율) → 칸. 칸마다
  - `cwd`: 셸의 현재 폴더
  - `input`: 셸이 뜨면 **쳐 넣는** 줄(`ssh node1`). 끝나도 셸이 남는다(Ghostty의 initial input과 같음).
  - `command`: 셸 **대신** 실행하는 명령(`-e`로 띄운 칸). 끝나면 칸이 닫힌다.
  - `ssh`: 로컬 셸 대신 내장 SSH로 여는 원격 칸(`node1`, `root@host:2222`, 10장). 나머지 키는 무시한다.
- **돌고 있는 프로그램**: 저장할 때 칸 앞에서 도는 프로그램이 다시 붙는 종류(ssh, mosh, et, herdr, tmux, zellij)면
  그 명령줄을 `input`으로 적는다. 손으로 ssh를 띄운 창을 저장해도 ssh가 살아난다. 빌드나 스크립트처럼 다시
  실행하면 위험한 것은 적지 않는다. (macOS는 `KERN_PROCARGS2`로 앞 프로세스 그룹의 인자를 읽는다.)
- **이름 붙인 배치**: 팔레트 `배치 저장`(이름 입력) → `~/.config/dusktty/layouts/<이름>.json`. 사람이 고칠 수 있는
  JSON. 팔레트 `배치 열기`나 `dusktty --layout=<이름>`으로 새 창에 연다.
- **마지막 상태 복원**: Ghostty 키 `window-save-state`(`default`/`always`면 복원, `never`면 안 함). `Cmd+Q`(또는 Dock·로그아웃
  종료) 때 모든 창을 `~/Library/Application Support/dusktty/session.json`에 저장하고 다음 실행 때 연다. 창 위치·크기와
  앞에 있던 탭까지. 창을 손으로 다 닫고 끝내면 세션을 지워 다음엔 새로 시작한다(Windows는 마지막 창을 닫는 것이 끝내기라 그 창 하나를 저장한다. 창 여럿을 다 남기려면 Ctrl+Shift+Q. 파일은 `%LOCALAPPDATA%\dusktty\session.json`). `-e`, PuTTY 주소, `--layout`을 주면 복원하지 않는다. PuTTY 주소나 `-e`로 띄운 실행(런처가 plink를 띄우는 경우 등)은 세션을 저장하지도 지우지도 않는다. 매번 같은 프로그램으로 시작하면서 창을 기억하게 하려면 `-e` 대신 설정 `command`(또는 `--command=`)를 쓴다(이때는 새 칸도 모두 그 명령으로 열린다).
- 숨은 탭의 칸은 그 탭이 처음 보일 때 셸을 띄운다(칸 크기를 알아야 시작하기 때문).
- 예: "공부" 배치 = 왼쪽 큰 칸 `herdr`, 오른쪽 위 `nvim notes.md`, 오른쪽 아래 빈 셸.
- 예: "lab" 배치 = 2×2, 각 칸 `ssh`가 `node1` / `node2` / `node3` / `node4`. `dusktty --layout=lab`으로 연다.
  VM을 껐다 켜도 칸에서 Enter로 다시 붙는다. `"input": "ssh node1"`로 쓰면 로컬 셸에서 시스템 ssh를 띄우는 방식이 된다(끊기면 로컬 셸로 돌아옴).

## 10. 원격 (SSH)

원격을 쓰는 길은 둘이다.

1. **로컬 셸에서 `ssh`나 `herdr --remote`를 친다.** 그냥 된다. 배치의 `input`이 이 방식.
2. **내장 SSH (`ssh.rs`).** 칸 자체가 원격 셸이다. 배치의 `ssh`가 이 방식.
   - 한 번 로그인한 연결 위에 탭·분할을 채널로 더 연다. 칸마다 다시 로그인하지 않는다.
   - 배치·세션에 원격 칸을 저장하고 복원 때 다시 접속한다.
   - 끊기면 칸에 알리고 Enter로 다시 접속한다(Esc는 닫기). 이때 원격 프로그램이 켜 둔 마우스 보고·커서 숨김·대체 화면을 끈다(5장).

**접속 대상** (`hosts.rs`)

- `~/.ssh/config`를 OpenSSH처럼 읽는다: `Host` 패턴(`*`, `?`, `!`), 한 줄에 여러 이름, 항목마다 처음 나온 값,
  첫 `Host` 앞의 줄은 모든 호스트에, `Include`는 그 자리에(`~`, `~/.ssh` 기준 상대 경로, 파일 이름의 `*`).
  `Match`는 `Match all`만 따르고 나머지 조건 블록은 건너뛴다.
- 쓰는 키: `HostName`(`%h`), `User`, `Port`, `IdentityFile`(여러 개, `%d %h %r %u %p`), `IdentitiesOnly`,
  `UserKnownHostsFile`, `StrictHostKeyChecking`, `ProxyJump`, `LocalForward`, `DynamicForward`.
- 사용자가 없으면 OpenSSH처럼 로컬 사용자 이름.
- 팔레트 "원격 접속"(`Cmd+Shift+O`, 메뉴 셸 → 원격 접속…)에 와일드카드가 아닌 호스트 이름이 뜬다.
  목록에 없는 `사용자@주소:포트`를 치고 Enter를 누르면 그 주소로 접속한다. 새 탭으로 열린다.
- 같은 목적지(`사용자@호스트:포트`로 비교)로 가는 칸은 이미 열린 연결을 같이 쓴다. 연결은 마지막 칸이 닫힐 때 끝난다.

**인증** (OpenSSH 순서)

1. `none`으로 서버가 받는 방식을 묻는다.
2. `-pw`가 있으면 비밀번호.
3. ssh-agent(`SSH_AUTH_SOCK`)의 키. `IdentitiesOnly yes`면 `IdentityFile`의 `.pub`과 같은 키만.
4. `IdentityFile`들, 없으면 `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa`. 암호가 걸린 키는 칸에서 암호를 묻는다(3번까지).
5. 키보드 대화형·비밀번호를 칸에서 묻는다(3번까지). `-pw`는 처음 나오는 숨김 질문의 답으로도 쓴다.

입력은 칸 안에서 받고 화면에 보이지 않으며 어디에도 남기지 않는다. 도중에 친 글자는 셸로 넘어가지 않는다.

**호스트 키**

- `UserKnownHostsFile`(없으면 `~/.ssh/known_hosts`)로 확인한다. 해시된 줄도 읽는다.
- 키가 바뀐 서버: 경고(지금 받은 키 지문, 저장된 파일)를 보여 주고, `yes`를 끝까지 쳐야만 저장된 키를 바꾸고 접속한다
  (PuTTY처럼 묻되, `y` 한 글자로는 넘어가지 않게). 그 호스트의 같은 종류 키 줄에서만 지우고, 다른 호스트와 같이
  적힌 줄은 그 호스트 이름만 뺀다. 해시된 줄도 찾는다. `StrictHostKeyChecking yes`면 묻지 않고 거절한다.
- 처음 보는 서버: `ask`(기본)면 지문을 보여 주고 y/n, `accept-new`·`no`면 받아들인다, `yes`면 거절.
  받아들인 키는 첫 파일에 적는다(`/dev/null`이면 적지 않음).
- 서버에 닿는 데만 10초 제한을 둔다. 키 질문·비밀번호를 기다리는 시간은 제한하지 않는다.

**원격 칸에서 분할·새 탭**

- 같은 연결 위에 셸 채널을 하나 더 연다. 서버가 거절하거나 10초 동안 아무것도 보내지 않으면 그 사실을 알린다.
- 새 창(`Cmd+N`)은 원격 칸에서 열어도 이 PC의 셸이다(탭·분할은 같은 일을 더, 새 창은 다른 일을 하러 연다). 로컬 칸에서는 그 폴더·WSL 배포판을 잇는다.

**아직 안 하는 것**

- 인증서(`-cert.pub`, 서버 인증서), `IdentityAgent`, 에이전트 전달, `HostKeyAlias`, `ControlMaster` 공유 소켓.
- SFTP 파일 탐색 칸(목록으로 둘러보기). 지금은 끌어 놓기와 경로로 받기만(10-1).
- 숨은 탭의 원격 칸이 비밀번호를 물으면 그 탭을 열어야 보인다(키 로그인은 상관없음).

**점프 호스트·터널** (M6, `tunnel.rs`)

| 항목 | 방법 |
|---|---|
| 점프 호스트 | `ProxyJump a,b`: 앞 홉 연결에서 `channel_open_direct_tcpip` → `into_stream()` → 다음 홉 `client::connect_stream`. 홉마다 자기 `~/.ssh/config` 설정(주소·사용자·키·호스트 키)으로 로그인하고, `-pw`는 마지막 목적지에만 쓴다. 각 홉에 닿는 데 10초 제한. 점프 호스트 자신의 `ProxyJump`는 따르지 않는다. 칸에 "a → b을(를) 거쳐 c에 접속합니다" 한 줄. |
| 로컬 포워딩 | `LocalForward [주소:]포트 호스트:포트`: 로컬 포트에서 받은 연결마다 `channel_open_direct_tcpip`. 주소를 안 쓰면 `127.0.0.1`, `*`는 `0.0.0.0`. |
| 동적 포워딩 | `DynamicForward [주소:]포트`: 로컬 SOCKS5 서버(인증 없음, CONNECT만). 이름은 서버 쪽에서 푼다. 서버가 못 닿으면 "host unreachable"로 답한다. |
| 손으로 전달 | 원격 칸에서 팔레트 "포트 전달": `8080`(서버의 같은 포트), `8080:db:5432`(`ssh -L` 형식), `8080 db:5432`, `socks 1080`. 그 연결 위에 바로 열고, 연결이 끝나면 닫힌다. "전달한 포트"로 설정에서 연 것까지 목록을 보고 골라 닫는다. 같은 로컬 포트는 두 번 열지 않는다. |
| 원격 포워딩 | `RemoteForward`: `tcpip_forward`. 필요해지면. |

- 터널은 목적지의 줄만 쓰고, 연결이 로그인한 뒤 셸이 뜨기 전에 연다. 열림/실패를 칸 첫머리에 한 줄씩 알린다.
- 연결이 끝나거나 끊기면 듣던 포트를 닫는다. Enter로 다시 접속하면 다시 연다. 점프 호스트 연결도 같이 닫는다.
- 읽지 못한 줄(유닉스 소켓 경로 등)은 칸에 알리고 건너뛴다.

## 10-1. 파일 주고받기 (`transfer.rs`, SFTP)

원격 칸의 SSH 연결 위에 SFTP 채널을 하나 더 연다(`russh-sftp 3.0.1`). 다시 로그인하지 않고, 점프 호스트 너머여도 된다.

- **올리기**: Finder에서 파일·폴더를 원격 칸에 끌어다 놓는다. 셸이 OSC 7로 알린 현재 폴더로, 알리지 않으면 홈 폴더로
  올린다. 폴더는 안의 것까지 올린다. 같은 이름이 있으면 묻는다(파일: 건너뛰기/바꾸기, 폴더: 건너뛰기/합치기).
- **받기**: 원격 칸에서 팔레트 `파일 받기` → 경로 입력(상대 경로는 위와 같은 기준, `~/`·절대 경로도 됨) → `~/Downloads`.
  같은 이름이 있으면 `이름 (2).확장자`. 끝나면 Finder에서 보여 준다. 폴더는 아직 받지 않는다.
- 진행률(퍼센트, 크기)과 결과는 아래쪽 알림으로. 같은 맥의 VM에서 200MB 받기 약 2.4초.
- 로컬 칸에 끌어다 놓으면 경로를 따옴표 처리해 입력한다(Ghostty와 같음).
- bash처럼 OSC 7을 보내지 않는 셸은 `PROMPT_COMMAND='printf "\e]7;file://%s%s\a" "$HOSTNAME" "$PWD"'`를 넣으면
  현재 폴더로 올라간다.

## 10-2. 앱 로그 (`log.rs`)

- dusktty가 한 일과 걸린 시간을 `~/Library/Logs/dusktty/dusktty-날짜.log`에 남긴다. 기본으로 켜져 있고, 하루 지난 파일은
  시작할 때 지운다. 메뉴 Help → 로그 폴더 열기(팔레트에도 있음)로 폴더를 연다(Console 앱에서도 보임). Windows는 `%LOCALAPPDATA%\dusktty\logs`.
- 남기는 것: 시작 단계(앱 실행, 설정, 창, 셸 시작, 첫 출력, 첫 화면)와 걸린 시간, 설정 문제, SSH 접속·로그인·끊김·터널,
  파일 전송 결과.
- 남기지 않는 것: 터미널에 치거나 나온 글자, 비밀번호(`-pw` 포함, 명령줄은 인자 개수만), 키 암호.
- 측정(M 시리즈 맥, 릴리스): 창 0.25~0.3초. 첫 프롬프트까지는 대부분 셸 설정이 걸리는 시간이다.

## 10-3. 화면 언어 (`lang.rs`)

- 한국어·영어. Ghostty의 `language` 키를 그대로 쓴다(`ko`, `en`, 비우면 맥의 언어). 설정 창 맨 위 `일반 → 언어`에서
  `시스템 / 한국어 / English`로 고르고, 다시 켜지 않아도 메뉴·팔레트·설정 창이 바로 바뀐다. 이미 터미널에 찍힌 안내는 그대로다.
- 문구는 `lang/ko.json`, `lang/en.json`에 키 → 문구로 모아 실행 파일에 넣는다. `t!("키")`, 값을 끼우면
  `t!("키", name = 값)`(문구 안의 `{name}`). 어느 파일에 키가 없으면 영어로, 영어에도 없으면 키 그대로.
- 언어팩: `~/.config/dusktty/lang/<코드>.json`을 넣고 `language = <코드>`로 쓴다. 빠진 키는 영어.
- 시험이 지킨다: 코드의 모든 키가 두 파일에 있고, 두 파일의 키와 `{이름}`이 같다.
- 팔레트는 화면 언어의 이름과 영어 검색어(keywords)로 찾는다. 한국어 화면에서는 영어로 쳐도 찾는다.

## 10-4. Windows (미리보기)

- 쓰는 흐름: dusktty → WSL → `ssh`. `portable-pty`가 ConPTY를 처리한다. 빌드는 GitHub Actions(`windows.yml`, 손으로 실행).
- ConPTY는 받은 키를 Windows 키 입력으로 바꾸고 못 읽는 건 버린다. 그래서 로컬 칸은 프로그램이 kitty 키보드나 modifyOtherKeys를 켜도 평범한 xterm 키를 보낸다(WSL→ssh→herdr→Claude Code에서 Backspace·Enter가 사라지던 것). 내장 SSH 칸은 ConPTY를 거치지 않아 그대로.
- ConPTY 뒤의 프로그램은 pty로는 볼 수 없다(맥은 pty 앞 프로세스 그룹으로 본다). cmd·PowerShell 칸은 셸의 자식 프로세스(`ssh.exe`, 셸보다 늦게 시작한 것만)를 앞 프로그램으로 본다: 출력을 읽을 때 1초마다 찾고, 찾으면 그 핸들이 끝났는지만 본다. 끝나면 남은 모드를 끄고(ssh가 끊긴 뒤 마우스 움직임이 프롬프트에 찍히던 것), 닫기 전에도 묻는다. 대체 화면·마우스 보고·다른 호스트의 OSC 7이 켜진 화면도 닫기 전에 묻는다.
- WSL 칸은 ConPTY를 거치지 않는다(`relay.rs`, `wsl-relay/`): `dusktty-wsl`이 WSL 안에서 pty를 열어 로그인 셸을 띄우고 wsl.exe의 표준 입출력으로 틀(종류 1바이트·길이 4바이트)을 주고받는다. 키·마우스는 그대로 가고, 앞 프로그램(`tcgetpgrp`)·비밀번호 입력(termios)·셸 폴더(`/proc/pid/cwd`)를 알려 맥과 같이 남은 모드 끄기·닫기 전 확인·다시 붙는 명령·분할 폴더가 된다. 정적 musl 빌드(x86_64·aarch64, `scripts/wsl-relay.sh`, `rust-lld`)를 exe에 넣고 처음 쓸 때 `%LOCALAPPDATA%\dusktty\wsl-relay\버전`에 꺼내 `wslpath`로 실행한다(DrvFs에서 실행이 안 되면 `~/.cache`로 복사). `wsl-relay = false`(설정 창)면 쓰지 않는다. HELLO(`dusktty-wsl`+버전) 앞에 WSL이 찍은 것은 버리고, 30초 안에 HELLO가 없거나 못 띄우면 칸에 한 줄 안내하고(이유는 로그) ConPTY로. 셸이 5초 안에 실패로 끝나면 칸을 남겨 이유를 보인다. 중계는 출력을 읽을 수 있는 만큼 모아 한 틀로, 한 번에 쓰고, 앞 프로그램은 출력마다 `tcgetpgrp` 하나로 보고 나머지 상태는 50ms마다 본다(조용하면 1초에 한 번 깨어남). 셸에는 SIGPIPE를 기본으로 돌려준다. TERM은 배포판에 terminfo가 없으면 xterm-256color.
- ConPTY로 여는 WSL은 `WSLENV`에 적힌 환경 변수만 넘기므로 `COLORTERM`·`TERM_PROGRAM`을 붙인다(TERM은 WSL 것 그대로).
- 셸은 cmd. 설정 `command = wsl.exe ~`면 모든 새 칸이 WSL이다. `-e` 명령은 cmd를 거치지 않고 바로 실행한다(비밀번호의 `&|^%` 보호).
- 화면: 시스템 제목 표시줄을 쓰고, 탭 줄은 탭이 둘 이상일 때만. 메뉴 막대가 없어 로그 폴더는 팔레트 "로그 폴더 열기".
  알림 센터·보안 입력 설정은 숨긴다.
- 키: Windows Terminal 방식(6장). 링크는 Ctrl+클릭, 끝내기는 Ctrl+Shift+Q.
  한/영 키는 GPUI가 입력기에 넘기지 않고 버려서, 창 메시지에서 직접 받는다(`keyboard.rs`). 입력기가 키를 가져갔으면
  (`VK_PROCESSKEY`) 한/영·한자 키를 `TranslateMessage`로 입력기에 넘기고, 아니면 한/영 모드를 직접 바꾼다.
- 그래픽카드가 없으면(GPUI가 그리는 0번 어댑터가 소프트웨어이거나 Microsoft 것: 클라우드 PC·VM, `gpu.rs`) Windows가
  CPU로 그린다. GPUI는 매 프레임 창 전체를 그리고, 키·마우스 입력 뒤 1초 동안은 바뀐 게 없어도 화면 주사율대로 다시
  내보낸다(그것도 전체를 다시 그림). 그래서 GPUI를 `vendor/gpui`에 넣어 그 1초 규칙을 끌 수 있게 하고, 실제로 그린
  프레임 수를 세게 고쳤다(`PRESENT_AFTER_INPUT`·`FRAMES_PRESENTED`, "dusktty:" 표시). 창 메시지에서는 `WM_PAINT`가 지난
  프레임 시작 뒤 약 33ms 안이거나 끝난 뒤 15ms 안에 오면 건너뛰고(초당 30번까지, 느린 프레임 뒤엔 쉼), 출력도 33ms
  간격으로 받아 그린다. 창 크기를 끄는 동안은 GPUI가 타이머로 직접 그려 이 제한 밖이다.
  로그: 시작할 때 그래픽 어댑터 이름, 5초마다 바쁜 칸(받은 양·화면 읽기 시간)과 바쁜 창(그린 횟수·그리는 시간).
- 파일 끌어다 놓기: 경로를 늘 따옴표로 감싼다(PowerShell은 작은따옴표). WSL 칸이면 `/mnt/c/…`(배포판 안의 파일 `\\wsl$\…`는
  `/home/…`)로 바꿔 넣는다. WSL 칸은 `command`가 `wsl.exe`이거나 셸이 OSC 7로 이 PC의 리눅스 폴더를 알린 칸.
- WSL(`wsl.rs`): 설치된 배포판을 레지스트리(`HKCU\…\Lxss`)에서 읽어(WSL을 깨우지 않음) 팔레트에 "새 탭: 이름 (WSL)"로 내놓고,
  `wsl.exe -d 이름 --cd ~`를 PowerShell 없이 바로 띄운다(Windows Terminal 프로필처럼). 배포판이 있으면 "새 탭: 명령 프롬프트"도.
  셸만 여는 WSL 칸(`wsl.exe`에 `~`·`--cd`·`-d`만 붙음)은 중계로 열고, 분할·새 탭은 같은 배포판의 같은 폴더(중계가 알려 줌,
  ConPTY로 열렸으면 OSC 7)로 열고 세션에도 그 폴더로 저장한다. 그 밖의 옵션(`-u root`, 명령)이 붙은 칸은 손대지 않는다.
  Docker Desktop 배포판은 뺀다.
- `ssh-config = auto`(기본): 내장 SSH를 연 칸이 WSL이면 그 배포판, 아니면 이 PC의 `~/.ssh`. 접속마다 정해 `ssh::Spec`에 담아 두고,
  그 접속에서 연 분할·다시 접속도 같은 것을 쓴다. `ssh-config = wsl`(또는 `wsl:배포판`, 설정 창의 "내장 SSH가 읽을 ~/.ssh"): 내장 SSH가 배포판 안의 `~/.ssh`를 `\\wsl.localhost\배포판`
  (안 되면 `\\wsl$`)으로 읽고 known_hosts도 거기 쓴다. 리눅스 경로는 그 아래로, `/mnt/c/…`는 `C:\…`로 바꾼다. 기본 사용자·`%u`는
  WSL 사용자(`/etc/wsl.conf`의 `[user] default`, 없으면 레지스트리 `DefaultUid`를 `/etc/passwd`에서 찾음). 꺼져 있는 배포판은
  읽을 때 켜지므로(몇 초) 호스트 목록은 UI 스레드 밖에서("읽는 중" 안내), 접속은 tokio 작업 스레드 밖에서(`spawn_blocking`)
  먼저 읽고, 읽는 동안 다른 스레드는 결과만 기다린다(설정 잠금은 붙잡지 않음). 못 읽으면 접속은 그 이유로 실패하고(Windows의
  설정·키·known_hosts로 대신 접속하지 않음) 호스트 목록은 비운 채 알린다. 실패는 30초 기억했다가 다시 시도한다.
  WSL 안의 ssh-agent는 Windows에서 닿지 않아, 암호 걸린 키는 칸에서 암호를 묻는다(Windows의 OpenSSH 에이전트는 그대로).
- 마지막 창을 X로 닫아도 세션을 저장한다(맥의 ⌘Q와 같게). 설정·세션·로그는 `%USERPROFILE%\.config\dusktty`,
  `%LOCALAPPDATA%\dusktty`.
- 복사·붙여넣기: Ctrl+Shift+C/V, Ctrl+Insert / Shift+Insert, 선택하면 복사, 오른쪽 클릭 붙여넣기. 입력칸(팔레트·검색)은 Ctrl+C/V,
  Ctrl+←/→·Ctrl+Backspace로 단어 단위.
- 한글 조합: GPUI가 "끝난 글자 + 새로 조합 중인 글자"를 한 메시지에서 거꾸로 처리해 조합 중인 글자가 지워지므로,
  그 메시지를 둘로 나눠 끝난 글자부터 넘긴다(`keyboard.rs`).
- 글꼴: 기본은 Cascadia Mono(Windows 11), 없으면 Consolas. 글꼴 목록이 한국어 이름(맑은 고딕)이라 영어 이름은 실제로 찾아서 확인한다.
- 벨: 창이 뒤에 있으면 작업 표시줄 단추가 앞으로 올 때까지 깜빡인다.
- SSH 에이전트: Windows OpenSSH 에이전트, 없으면 PuTTY의 Pageant. 홈은 `USERPROFILE`, `~\`도 홈으로 푼다.
  받은 파일은 시스템이 아는 다운로드 폴더(옮겨 둔 곳 포함)로 간다.
- `file://` 링크는 열지 않고 탐색기에서 보여 준다(열면 프로그램이 실행될 수 있어서).
- 받은 파일에는 `Zone.Identifier`(인터넷에서 받음)를 붙인다. 파일 이름의 `\:*?"<>|`, 끝의 점·공백, 장치 이름(`CON`, `NUL` 등)은 바꾼다.

## 11. 나중에 할 것

| 항목 | 메모 |
|---|---|
| Windows 남은 것 | 셸 고르기(PowerShell·Git Bash, 기본 셸 설정. WSL과 cmd는 팔레트에 있음), 새 칸이 이웃 칸 폴더에서 시작, 칸에서 도는 프로그램 확인(닫기 전 묻기·다시 붙는 명령 저장), 비밀번호 입력 감지, 알림. 실제 PC에서 볼 것: ConPTY를 거칠 때 screen 같은 프로그램의 줄 어긋남, 화면 잠금·해제 뒤 창 버튼과 다시 그리기. |
| 알림 누르면 그 탭으로 | 지금은 알림을 누르면 앱만 앞으로 온다. |

## 12. 위험과 정할 것

- **libghostty 바인딩**: 1.0.2용 정식 릴리스가 나오면 커밋 고정을 버전 번호로 바꾼다.
- **ssh_config 해석 범위**: OpenSSH의 `Match`, `ProxyCommand`, 토큰(`%h` 등)은 v1에서 다루지 않는다.
  해석하지 못한 줄은 접속 때 한 줄로 알린다.
- **GPUI 위젯 부재**: 입력칸·목록을 직접 만든다. `gpui-component`는 GPUI git 버전에 묶여 있어 0.2.2와
  맞지 않을 수 있어 쓰지 않는다.
- **배경 투명·블러**: 불투명(`background-opacity = 1`)이면 흐림을 끄고, 투명할 때 `background-blur`가 있을 때만 흐린다
  (Windows의 아크릴 흐림은 창 끌기를 느리게 한다). Ghostty의 `background-blur-radius`처럼 보이는지는 실측.

## 12-1. 배포할 때

- 라이브러리 고지 `THIRD_PARTY_LICENSES.html`은 의존성이 바뀌면 다시 만든다:
  `cargo about generate -c scripts/licenses/about.toml scripts/licenses/about.hbs -o THIRD_PARTY_LICENSES.html`.
  Windows 결과물에는 exe와 함께 LICENSE와 이 파일이 들어간다. 맥 앱을 나눠 줄 때도 같이 넣는다.
- 맥 실행 파일을 나눠 줄 때는 안의 홈 경로를 `--remap-path-prefix`로 지운다.

## 13. 단계

M0 뼈대(로컬 셸, 칸 하나) → M1 분할·탭·창 → M2 팔레트·검색 → 디자인 → M3 Ghostty 호환·설정 창 → M4 배치 →
M5 원격 → M6 점프·터널 → Windows(미리보기)까지 했다. 지금은 매일 쓰며 다듬는다.
