# rttx shell integration for fish: tells rttx where the shell is and what it
# runs.

# The history of this pane is its own: fish keeps one for each name. Its
# file starts as a copy of the history this shell would have had. A user
# who turned the history off keeps it off.
if set -q RTTX_PANE; and begin; not set -q fish_history; or test -n "$fish_history"; end
    set -l __rttx_from fish
    set -q fish_history; and set __rttx_from $fish_history
    set -l __rttx_name rttx_(string replace --all -- - _ $RTTX_PANE)
    set -l __rttx_data $HOME/.local/share
    set -q XDG_DATA_HOME; and test -n "$XDG_DATA_HOME"; and set __rttx_data $XDG_DATA_HOME
    if not test -e $__rttx_data/fish/{$__rttx_name}_history; and test -r $__rttx_data/fish/{$__rttx_from}_history
        command cp -- $__rttx_data/fish/{$__rttx_from}_history $__rttx_data/fish/{$__rttx_name}_history 2>/dev/null
    end
    set -g fish_history $__rttx_name
end

function __rttx_prompt --on-event fish_prompt
    printf '\033]7;file://%s%s\007\033]133;A\007' (hostname) (string escape --style=url -- $PWD)
end

function __rttx_command --on-event fish_preexec
    printf '\033]133;C;cmdline_url=%s\007' (string escape --style=url -- $argv[1])
end

function __rttx_done --on-event fish_postexec
    printf '\033]133;D;%s\007' $status
end
