# dusktty shell integration for zsh. dusktty starts zsh with ZDOTDIR pointing
# here, so this file is read in place of ~/.zshenv. It points zsh back at the
# user's own files first, then marks where each prompt starts and each command
# runs (OSC 133), so the terminal can move through the scrollback by command.

if [[ -n "${DUSKTTY_ZDOTDIR+set}" ]]; then
  ZDOTDIR=$DUSKTTY_ZDOTDIR
  unset DUSKTTY_ZDOTDIR
else
  unset ZDOTDIR
fi

# The user's own .zshenv, from where zsh would have read it.
if [[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]]; then
  builtin source -- "${ZDOTDIR:-$HOME}/.zshenv"
fi

if [[ -o interactive ]]; then
  autoload -Uz add-zsh-hook
  typeset -g _dusktty_ran=

  # A where the prompt starts: printed, not put in PS1, so a theme that sets PS1
  # (at every prompt, or after this hook) can't take it away. The prompt is
  # drawn after every precmd hook has run.
  _dusktty_precmd() {
    local ret=$?
    if [[ -n $_dusktty_ran ]]; then
      builtin print -n "\e]133;D;$ret\a"
      _dusktty_ran=
    fi
    builtin print -n "\e]133;A\a"
  }

  # B where typing starts, once the prompt is drawn.
  _dusktty_line_init() {
    builtin print -n "\e]133;B\a"
  }

  _dusktty_preexec() {
    _dusktty_ran=1
    builtin print -n "\e]133;C\a"
  }

  # Hooked up at the first prompt, once the user's files have all been read.
  _dusktty_start() {
    add-zsh-hook -d precmd _dusktty_start
    add-zsh-hook precmd _dusktty_precmd
    add-zsh-hook preexec _dusktty_preexec
    autoload -Uz add-zle-hook-widget && add-zle-hook-widget line-init _dusktty_line_init
    _dusktty_precmd
  }
  add-zsh-hook precmd _dusktty_start
fi
