# Slug completion for bash. Enable it with, in ~/.bashrc:
#   eval "$(slug completions bash)"
# Candidates are read into an array and compared as text: none is expanded or
# evaluated, as `compgen -W` would.
_slug() {
    local line current='' joined=0 i
    local -a words=()
    # Bash splits words at `:` and `=`; put them back together.
    for ((i = 1; i <= COMP_CWORD; i++)); do
        line=${COMP_WORDS[i]}
        if [[ ${#words[@]} -gt 0 && ($line == ':' || $line == '=' || $joined == 1) ]]; then
            words[${#words[@]} - 1]+=$line
        else
            words+=("$line")
        fi
        joined=0
        [[ $line == ':' || $line == '=' ]] && joined=1
    done
    current=${words[${#words[@]} - 1]}

    local -a found=() paths=()
    local directive='' suffixes suffix path real
    while IFS= read -r line; do
        case $line in
            $'\t'*) directive=${line#$'\t'} ;;
            "$current"*) found+=("$line") ;;
        esac
    done < <(command slug __complete "${words[@]}" 2>/dev/null)

    if [[ -n $directive ]]; then
        suffixes=''
        [[ $directive == 'files '* ]] && suffixes=${directive#files }
        if [[ $directive == dirs ]]; then
            while IFS= read -r path; do found+=("$path"); done < <(compgen -d -- "$current")
        else
            while IFS= read -r path; do
                # `compgen` keeps a `~/` as typed, which `-d` does not read.
                real=$path
                [[ $path == '~/'* ]] && real=$HOME/${path#??}
                if [[ -z $suffixes || -d $real ]]; then
                    found+=("$path")
                    continue
                fi
                for suffix in $suffixes; do
                    [[ $path == *"$suffix" ]] && found+=("$path") && break
                done
            done < <(compgen -f -- "$current")
        fi
        compopt -o filenames 2>/dev/null
    fi

    # Bash replaces only what follows the last `:` or `=`.
    local drop=''
    if [[ $current == *[:=]* && $COMP_WORDBREAKS == *:* ]]; then
        drop=${current%"${current##*[:=]}"}
    fi
    COMPREPLY=()
    for line in "${found[@]+"${found[@]}"}"; do
        COMPREPLY+=("${line#"$drop"}")
    done
}
# Bash 3.2, as macOS has, has no `compopt`: there every candidate is treated
# as a file name, which quotes it and marks folders.
if type compopt >/dev/null 2>&1; then
    complete -F _slug slug
else
    complete -o filenames -F _slug slug
fi
