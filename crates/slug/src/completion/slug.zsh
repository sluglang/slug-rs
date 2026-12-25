#compdef slug
# Slug completion for zsh. Enable it with, in ~/.zshrc:
#   eval "$(slug completions zsh)"
_slug() {
    local line directive=''
    local -a found
    while IFS= read -r line; do
        case $line in
            $'\t'*) directive=${line#$'\t'} ;;
            *) found+=("$line") ;;
        esac
    done < <(command slug __complete "${(@Q)words[2,CURRENT]}" 2>/dev/null)

    if (( ${#found} )); then
        if [[ ${words[CURRENT]} == *:* ]]; then
            # Leave the path as typed: adding it again would quote its `~`.
            compset -P '*:'
            compadd -- "${found[@]##*:}"
        else
            compadd -- "${found[@]}"
        fi
    fi
    case $directive in
        dirs) _files -/ ;;
        files) _files ;;
        'files '*) _files -g "*(${(j:|:)${=directive#files }})(-.)" ;;
    esac
}
if (( ! $+functions[compdef] )); then
    autoload -Uz compinit && compinit
fi
compdef _slug slug
