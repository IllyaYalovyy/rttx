# rttx shell integration for fish: tells rttx where the shell is and what it
# runs.

function __rttx_prompt --on-event fish_prompt
    printf '\033]7;file://%s%s\007\033]133;A\007' (hostname) (string escape --style=url -- $PWD)
end

function __rttx_command --on-event fish_preexec
    printf '\033]133;C;cmdline_url=%s\007' (string escape --style=url -- $argv[1])
end

function __rttx_done --on-event fish_postexec
    printf '\033]133;D;%s\007' $status
end
