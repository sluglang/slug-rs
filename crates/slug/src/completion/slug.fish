# Slug completion for fish. Enable it with, in ~/.config/fish/config.fish:
#   slug completions fish | source
function __slug_complete
    set -l words (commandline -opc) (commandline -ct)
    set -l current (commandline -ct)
    for line in (command slug __complete $words[2..] 2>/dev/null)
        if not string match -q -- \t'*' $line
            echo $line
            continue
        end
        set -l directive (string split ' ' -- (string sub -s 2 -- $line))
        for path in (__fish_complete_path $current)
            set -l name (string split -f1 \t -- $path)
            if string match -q -- '*/' $name
                echo $path
            else if test $directive[1] = files
                if test (count $directive) = 1
                    echo $path
                else
                    for suffix in $directive[2..]
                        string match -q -- "*$suffix" $name; and echo $path; and break
                    end
                end
            end
        end
    end
end
complete -c slug -f -a '(__slug_complete)'
