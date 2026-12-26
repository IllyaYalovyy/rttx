# rttx shell integration for zsh.
#
# rttx points ZDOTDIR at the directory of this file so that zsh reads it
# first. It hands ZDOTDIR back, reads the user's own file, and tells rttx
# where the shell is and what it runs.

if [[ -n ${RTTX_USER_ZDOTDIR+set} ]]; then
    export ZDOTDIR=$RTTX_USER_ZDOTDIR
else
    unset ZDOTDIR
fi
unset RTTX_USER_ZDOTDIR
if [[ -r ${ZDOTDIR:-$HOME}/.zshenv ]]; then source "${ZDOTDIR:-$HOME}/.zshenv"; fi

if [[ -o interactive ]]; then
    # Percent-encodes its argument byte by byte.
    __rttx_encode() {
        emulate -L zsh
        setopt no_multibyte extended_glob
        print -rn -- "${1//(#m)[^a-zA-Z0-9\/._~-]/%${(l:2::0:)$(([##16]#MATCH))}}"
    }

    # Before each prompt: how the last command ended, where the shell is,
    # and that a prompt follows.
    __rttx_prompt() {
        local code=$?
        printf '\033]133;D;%s\007\033]7;file://%s%s\007\033]133;A\007' \
            "$code" "$HOST" "$(__rttx_encode "$PWD")"
    }

    # Before a command runs: which one.
    __rttx_command() {
        printf '\033]133;C;cmdline_url=%s\007' "$(__rttx_encode "$1")"
    }

    autoload -Uz add-zsh-hook
    add-zsh-hook precmd __rttx_prompt
    add-zsh-hook preexec __rttx_command
fi
