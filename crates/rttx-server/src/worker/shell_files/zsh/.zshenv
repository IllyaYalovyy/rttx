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
typeset -g __rttx_history=${RTTX_HISTORY-}
unset RTTX_HISTORY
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

    # Before the first prompt, once the user's files had their say on
    # where the history is: the history of this pane is its own. Its file
    # starts as a copy of the history this shell would have had, and gets
    # each command as it is run, so that it is all there after a crash.
    __rttx_own_history() {
        add-zsh-hook -d precmd __rttx_own_history
        if [[ ! -e $__rttx_history && -r ${HISTFILE-} ]]; then
            command cp -- "$HISTFILE" "$__rttx_history" 2>/dev/null
        fi
        (( HISTSIZE >= 1000 )) || HISTSIZE=1000
        (( SAVEHIST > 0 )) || SAVEHIST=$HISTSIZE
        fc -p "$__rttx_history"
        if [[ ! -o share_history && ! -o inc_append_history_time ]]; then
            setopt inc_append_history
        fi
        unset __rttx_history
    }

    autoload -Uz add-zsh-hook
    add-zsh-hook precmd __rttx_prompt
    add-zsh-hook preexec __rttx_command
    if [[ -n $__rttx_history ]]; then
        add-zsh-hook precmd __rttx_own_history
    fi
fi
