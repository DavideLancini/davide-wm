# Loaded by davide-wm's terminal through --rcfile for its own shells: the
# user's ~/.bashrc first, then the prompt marks (OSC 133) the terminal uses
# for history suggestions. Nothing of the user's is edited.
[ -r "$HOME/.bashrc" ] && . "$HOME/.bashrc"

if [[ $- == *i* ]] && (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    __dwm_a='\[\e]133;A\a\]'
    __dwm_b='\[\e]133;B\a\]'
    __dwm_n= __dwm_c=

    # The last history entry: number in __dwm_n, command in __dwm_c.
    __dwm_last() {
        local h
        h=$(HISTTIMEFORMAT= builtin history 1)
        h=${h#"${h%%[![:space:]]*}"}
        __dwm_n=${h%%[[:space:]]*}
        __dwm_c=${h:${#__dwm_n}+2}
    }

    __dwm_prompt() {
        local st=$?
        __dwm_last
        # The history file is read after this file, so the first prompt only
        # takes note of where it ends.
        if [[ -n ${__dwm_ready-} && -n $__dwm_n && $__dwm_n != "$__dwm_seen" && $__dwm_c != [[:space:]]* && $__dwm_c != *[[:cntrl:]]* ]]; then
            printf '\e]133;D;%s;cmdline=%s\a' "$st" "$__dwm_c"
        else
            printf '\e]133;D;%s\a' "$st"
        fi
        __dwm_ready=1
        __dwm_seen=$__dwm_n
        PS1=${PS1//"$__dwm_a"/}
        PS1=${PS1//"$__dwm_b"/}
        PS1=$__dwm_a$PS1$__dwm_b
        return $st
    }

    [[ $PS0 == *'133;C'* ]] || PS0=${PS0-}'\e]133;C\a'
    if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
        PROMPT_COMMAND+=(__dwm_prompt)
    else
        PROMPT_COMMAND=${PROMPT_COMMAND:+$PROMPT_COMMAND$'\n'}__dwm_prompt
    fi
fi
