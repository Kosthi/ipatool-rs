use std::path::Path;

use clap::ValueEnum;
use ipatool_core::account_store::ACCOUNTS_FILE_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

pub fn print_completions(shell: Shell) {
    print!("{}", completion_script(shell));
}

pub fn completion_script(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => BASH_COMPLETION,
        Shell::Zsh => ZSH_COMPLETION,
        Shell::Fish => FISH_COMPLETION,
    }
}

/// Pure metadata reader for `<data_dir>/accounts.json` used by shell tab-completion.
/// Never unlocks the OS keyring, never emits secrets or errors, and always exits cleanly.
pub fn print_saved_account_candidates(data_dir: &Path) {
    for candidate in read_saved_account_candidates(data_dir) {
        println!("{candidate}");
    }
}

pub fn read_saved_account_candidates(data_dir: &Path) -> Vec<String> {
    let path = data_dir.join(ACCOUNTS_FILE_NAME);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    collect_account_candidates_from_json(&raw)
}

fn collect_account_candidates_from_json(raw: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(entries) = val.get("accounts").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };

    let mut aliases = Vec::new();
    let mut emails = Vec::new();

    for entry in entries {
        if let Some(alias) = entry
            .get("alias")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            aliases.push(alias.to_string());
        }
        if let Some(email) = entry
            .get("email")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            emails.push(email.to_string());
        }
    }

    aliases.sort();
    aliases.dedup();
    emails.sort();
    emails.dedup();

    let mut out = Vec::with_capacity(aliases.len() + emails.len());
    for alias in aliases {
        out.push(alias);
    }
    for email in emails {
        if !out.contains(&email) {
            out.push(email);
        }
    }
    out
}

const BASH_COMPLETION: &str = r#"_ipatool_accounts() {
    local bin="${COMP_WORDS[0]:-ipatool}"
    "$bin" __complete-accounts 2>/dev/null
}

_ipatool() {
    local cur prev words cword
    if declare -F _init_completion >/dev/null 2>&1; then
        _init_completion -n : || return
    else
        COMPREPLY=()
        cur="${COMP_WORDS[COMP_CWORD]}"
        prev="${COMP_WORDS[COMP_CWORD-1]}"
        words=("${COMP_WORDS[@]}")
        cword=$COMP_CWORD
    fi

    local global_opts="--account --format --verbose --non-interactive --help --version -h -V"
    local platforms="iphone ipad tvos macos visionos"
    local formats="text json"

    case "$prev" in
        --account)
            local accs
            accs="$(_ipatool_accounts)"
            COMPREPLY=( $(compgen -W "$accs" -- "$cur") )
            declare -F __ltrim_colon_completions >/dev/null 2>&1 && __ltrim_colon_completions "$cur"
            return 0
            ;;
        --format)
            COMPREPLY=( $(compgen -W "$formats" -- "$cur") )
            return 0
            ;;
        -p|--platform)
            COMPREPLY=( $(compgen -W "$platforms" -- "$cur") )
            return 0
            ;;
        -o|--output)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
        --country|-l|--limit|-b|--bundle-identifier|-i|--app-id|--version-id|--email|--password|--auth-code|--alias|--host|--port)
            return 0
            ;;
    esac

    if [[ "$cur" == --account=* ]]; then
        local prefix="${cur#--account=}"
        local accs
        accs="$(_ipatool_accounts)"
        COMPREPLY=( $(compgen -W "$accs" -- "$prefix") )
        return 0
    fi

    local cmd="" subcmd="" i=1
    while [[ $i -lt $cword ]]; do
        local w="${words[$i]}"
        case "$w" in
            --account|--format|-p|--platform|-o|--output|--country|-l|--limit|-b|--bundle-identifier|-i|--app-id|--version-id|--email|--password|--auth-code|--alias|--host|--port)
                ((i += 2))
                continue
                ;;
            -*)
                ((i += 1))
                continue
                ;;
        esac
        if [[ -z "$cmd" ]]; then
            cmd="$w"
        elif [[ -z "$subcmd" ]]; then
            subcmd="$w"
        fi
        ((i += 1))
    done

    if [[ -z "$cmd" ]]; then
        local cmds="auth search purchase download version install completions help"
        COMPREPLY=( $(compgen -W "$cmds $global_opts" -- "$cur") )
        return 0
    fi

    case "$cmd" in
        auth)
            if [[ -z "$subcmd" ]]; then
                COMPREPLY=( $(compgen -W "login list ls switch use info alias revoke logout $global_opts" -- "$cur") )
                return 0
            fi
            case "$subcmd" in
                login)
                    COMPREPLY=( $(compgen -W "--email --password --auth-code --alias --no-switch $global_opts" -- "$cur") )
                    ;;
                list|ls)
                    COMPREPLY=( $(compgen -W "$global_opts" -- "$cur") )
                    ;;
                switch|use|info)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "$global_opts" -- "$cur") )
                    else
                        local accs
                        accs="$(_ipatool_accounts)"
                        COMPREPLY=( $(compgen -W "$accs" -- "$cur") )
                    fi
                    ;;
                alias)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "--unset $global_opts" -- "$cur") )
                    else
                        local accs
                        accs="$(_ipatool_accounts)"
                        COMPREPLY=( $(compgen -W "$accs" -- "$cur") )
                    fi
                    ;;
                revoke|logout)
                    if [[ "$cur" == -* ]]; then
                        COMPREPLY=( $(compgen -W "--all $global_opts" -- "$cur") )
                    else
                        local accs
                        accs="$(_ipatool_accounts)"
                        COMPREPLY=( $(compgen -W "$accs" -- "$cur") )
                    fi
                    ;;
            esac
            ;;
        search)
            COMPREPLY=( $(compgen -W "-l --limit -p --platform --country $global_opts" -- "$cur") )
            ;;
        purchase)
            COMPREPLY=( $(compgen -W "-b --bundle-identifier -p --platform --accept-terms $global_opts" -- "$cur") )
            ;;
        download)
            COMPREPLY=( $(compgen -W "-b --bundle-identifier -i --app-id --version-id -o --output --purchase --accept-terms -p --platform $global_opts" -- "$cur") )
            ;;
        version)
            if [[ -z "$subcmd" ]]; then
                COMPREPLY=( $(compgen -W "list meta $global_opts" -- "$cur") )
                return 0
            fi
            case "$subcmd" in
                list)
                    COMPREPLY=( $(compgen -W "-i --app-id -b --bundle-identifier -p --platform $global_opts" -- "$cur") )
                    ;;
                meta)
                    COMPREPLY=( $(compgen -W "-i --app-id -b --bundle-identifier --version-id -p --platform $global_opts" -- "$cur") )
                    ;;
            esac
            ;;
        install)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--host -p --port --once $global_opts" -- "$cur") )
            else
                COMPREPLY=( $(compgen -f -X '!*.ipa' -- "$cur") $(compgen -d -- "$cur") )
            fi
            ;;
        completions)
            COMPREPLY=( $(compgen -W "bash zsh fish" -- "$cur") )
            ;;
    esac
}

complete -F _ipatool ipatool
"#;

const ZSH_COMPLETION: &str = r#"#compdef ipatool

_ipatool_accounts() {
    local -a accounts
    accounts=(${(f)"$("${ipatool_bin:-ipatool}" __complete-accounts 2>/dev/null)"})
    if (( ${#accounts[@]} > 0 )); then
        _describe -t accounts 'saved account' accounts
    fi
}

_ipatool_global_opts() {
    _arguments \
        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
        '--format=[Output format]:format:(text json)' \
        '--verbose[Enable debug logging]' \
        '--non-interactive[Disable interactive prompts]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '(-V --version)'{-V,--version}'[Print version]'
}

_ipatool() {
    local curcontext="$curcontext" state line
    local ipatool_bin="${words[1]:-ipatool}"
    typeset -A opt_args

    _arguments -C \
        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
        '--format=[Output format]:format:(text json)' \
        '--verbose[Enable debug logging]' \
        '--non-interactive[Disable interactive prompts]' \
        '(-h --help)'{-h,--help}'[Print help]' \
        '(-V --version)'{-V,--version}'[Print version]' \
        '1: :->cmd' \
        '*::arg:->args'

    case "$state" in
        cmd)
            local -a commands
            commands=(
                'auth:Manage Apple ID accounts and credentials'
                'search:Search the App Store catalog'
                'purchase:Claim a free App Store license'
                'download:Download an App Store package (.ipa / .pkg)'
                'version:List or inspect historical app versions'
                'install:Wirelessly install a local IPA over LAN via QR code'
                'completions:Generate shell completion scripts'
                'help:Print help information'
            )
            _describe -t commands 'ipatool command' commands
            ;;
        args)
            case "$line[1]" in
                auth)
                    _arguments -C \
                        '1: :->auth_cmd' \
                        '*::auth_arg:->auth_args'
                    case "$state" in
                        auth_cmd)
                            local -a auth_commands
                            auth_commands=(
                                'login:Sign in to an Apple ID account'
                                'list:List all saved Apple ID accounts'
                                'ls:List all saved Apple ID accounts'
                                'switch:Switch the active default Apple ID account'
                                'use:Switch the active default Apple ID account'
                                'info:Display saved Apple ID account details'
                                'alias:Set or clear an alias for a saved account'
                                'revoke:Sign out and remove saved credentials'
                                'logout:Sign out and remove saved credentials'
                            )
                            _describe -t auth_commands 'auth action' auth_commands
                            ;;
                        auth_args)
                            case "$line[1]" in
                                login)
                                    _arguments \
                                        '--email=[Apple ID email]:email:' \
                                        '--password=[Apple ID password]:password:' \
                                        '--auth-code=[6-digit 2FA verification code]:code:' \
                                        '--alias=[Profile alias (e.g. us, jp)]:alias:' \
                                        '--no-switch[Keep current active account unchanged]' \
                                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                                        '--format=[Output format]:format:(text json)' \
                                        '--verbose[Enable debug logging]' \
                                        '--non-interactive[Disable interactive prompts]'
                                    ;;
                                list|ls)
                                    _ipatool_global_opts
                                    ;;
                                switch|use|info)
                                    _arguments \
                                        '1:account:_ipatool_accounts' \
                                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                                        '--format=[Output format]:format:(text json)' \
                                        '--verbose[Enable debug logging]' \
                                        '--non-interactive[Disable interactive prompts]'
                                    ;;
                                alias)
                                    _arguments \
                                        '1:account:_ipatool_accounts' \
                                        '2:alias:' \
                                        '--unset[Clear existing alias]' \
                                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                                        '--format=[Output format]:format:(text json)' \
                                        '--verbose[Enable debug logging]' \
                                        '--non-interactive[Disable interactive prompts]'
                                    ;;
                                revoke|logout)
                                    _arguments \
                                        '1:account:_ipatool_accounts' \
                                        '--all[Remove all saved accounts]' \
                                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                                        '--format=[Output format]:format:(text json)' \
                                        '--verbose[Enable debug logging]' \
                                        '--non-interactive[Disable interactive prompts]'
                                    ;;
                            esac
                            ;;
                    esac
                    ;;
                search)
                    _arguments \
                        '1:search term:' \
                        '(-l --limit)'{-l,--limit}'=[Maximum results]:limit:' \
                        '(-p --platform)'{-p,--platform}'=[Target platform]:platform:(iphone ipad tvos macos visionos)' \
                        '--country=[App Store country code]:country:' \
                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                        '--format=[Output format]:format:(text json)' \
                        '--verbose[Enable debug logging]' \
                        '--non-interactive[Disable interactive prompts]'
                    ;;
                purchase)
                    _arguments \
                        '(-b --bundle-identifier)'{-b,--bundle-identifier}'=[App bundle identifier]:bundle_id:' \
                        '(-p --platform)'{-p,--platform}'=[Target platform]:platform:(iphone ipad tvos macos visionos)' \
                        '--accept-terms[Accept pending App Store terms if required]' \
                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                        '--format=[Output format]:format:(text json)' \
                        '--verbose[Enable debug logging]' \
                        '--non-interactive[Disable interactive prompts]'
                    ;;
                download)
                    _arguments \
                        '(-b --bundle-identifier)'{-b,--bundle-identifier}'=[App bundle identifier]:bundle_id:' \
                        '(-i --app-id)'{-i,--app-id}'=[Numeric App ID]:app_id:' \
                        '--version-id=[Historical external version ID]:version_id:' \
                        '(-o --output)'{-o,--output}'=[Output file path]:file:_files' \
                        '--purchase[Auto-claim free license if needed]' \
                        '--accept-terms[Accept pending App Store terms if required]' \
                        '(-p --platform)'{-p,--platform}'=[Target platform]:platform:(iphone ipad tvos macos visionos)' \
                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                        '--format=[Output format]:format:(text json)' \
                        '--verbose[Enable debug logging]' \
                        '--non-interactive[Disable interactive prompts]'
                    ;;
                version)
                    _arguments -C \
                        '1: :->ver_cmd' \
                        '*::ver_arg:->ver_args'
                    case "$state" in
                        ver_cmd)
                            local -a ver_commands
                            ver_commands=(
                                'list:List historical external version IDs'
                                'meta:Inspect version metadata for an external version ID'
                            )
                            _describe -t ver_commands 'version action' ver_commands
                            ;;
                        ver_args)
                            case "$line[1]" in
                                list)
                                    _arguments \
                                        '(-i --app-id)'{-i,--app-id}'=[Numeric App ID]:app_id:' \
                                        '(-b --bundle-identifier)'{-b,--bundle-identifier}'=[App bundle identifier]:bundle_id:' \
                                        '(-p --platform)'{-p,--platform}'=[Target platform]:platform:(iphone ipad tvos macos visionos)' \
                                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                                        '--format=[Output format]:format:(text json)' \
                                        '--verbose[Enable debug logging]' \
                                        '--non-interactive[Disable interactive prompts]'
                                    ;;
                                meta)
                                    _arguments \
                                        '(-i --app-id)'{-i,--app-id}'=[Numeric App ID]:app_id:' \
                                        '(-b --bundle-identifier)'{-b,--bundle-identifier}'=[App bundle identifier]:bundle_id:' \
                                        '--version-id=[Historical external version ID]:version_id:' \
                                        '(-p --platform)'{-p,--platform}'=[Target platform]:platform:(iphone ipad tvos macos visionos)' \
                                        '--account=[Select saved Apple ID account]:account:_ipatool_accounts' \
                                        '--format=[Output format]:format:(text json)' \
                                        '--verbose[Enable debug logging]' \
                                        '--non-interactive[Disable interactive prompts]'
                                    ;;
                            esac
                            ;;
                    esac
                    ;;
                install)
                    _arguments \
                        '1:ipa file:_files -g "*.ipa"' \
                        '--host=[Override advertised LAN IP or hostname]:host:' \
                        '(-p --port)'{-p,--port}'=[TCP port]:port:' \
                        '--once[Exit after first completed IPA transfer]' \
                        '--format=[Output format]:format:(text json)' \
                        '--verbose[Enable debug logging]' \
                        '--non-interactive[Disable interactive prompts]'
                    ;;
                completions)
                    _arguments '1:shell:(bash zsh fish)'
                    ;;
            esac
            ;;
    esac
}

if [ "$funcstack[1]" = "_ipatool" ]; then
    _ipatool "$@"
else
    compdef _ipatool ipatool
fi
"#;

const FISH_COMPLETION: &str = r#"function __ipatool_accounts
    command ipatool __complete-accounts 2>/dev/null
end

function __ipatool_needs_command
    set -l cmd (commandline -opc)
    set -l skip_next 0
    for i in (seq 2 (count $cmd))
        if test $skip_next -eq 1
            set skip_next 0
            continue
        end
        switch $cmd[$i]
            case --account --format -p --platform -o --output --country -l --limit -b --bundle-identifier -i --app-id --version-id --email --password --auth-code --alias --host --port
                set skip_next 1
            case '-*'
                continue
            case '*'
                return 1
        end
    end
    return 0
end

function __ipatool_using_subcommand
    set -l expected $argv
    set -l cmd (commandline -opc)
    set -l words
    set -l skip_next 0
    for i in (seq 2 (count $cmd))
        if test $skip_next -eq 1
            set skip_next 0
            continue
        end
        switch $cmd[$i]
            case --account --format -p --platform -o --output --country -l --limit -b --bundle-identifier -i --app-id --version-id --email --password --auth-code --alias --host --port
                set skip_next 1
            case '-*'
                continue
            case '*'
                set -a words $cmd[$i]
        end
    end
    if test (count $words) -lt (count $expected)
        return 1
    end
    for idx in (seq 1 (count $expected))
        if test "$words[$idx]" != "$expected[$idx]"
            return 1
        end
    end
    return 0
end

function __ipatool_using_exact_subcommand
    set -l expected $argv
    set -l cmd (commandline -opc)
    set -l words
    set -l skip_next 0
    for i in (seq 2 (count $cmd))
        if test $skip_next -eq 1
            set skip_next 0
            continue
        end
        switch $cmd[$i]
            case --account --format -p --platform -o --output --country -l --limit -b --bundle-identifier -i --app-id --version-id --email --password --auth-code --alias --host --port
                set skip_next 1
            case '-*'
                continue
            case '*'
                set -a words $cmd[$i]
        end
    end
    test (count $words) -eq (count $expected); and __ipatool_using_subcommand $expected
end

complete -c ipatool -f

# Global flags
complete -c ipatool -l account -r -a "(__ipatool_accounts)" -d "Select saved Apple ID account"
complete -c ipatool -l format -r -a "text json" -d "Output format"
complete -c ipatool -l verbose -d "Enable debug logging"
complete -c ipatool -l non-interactive -d "Disable interactive prompts"
complete -c ipatool -s h -l help -d "Print help"
complete -c ipatool -s V -l version -d "Print version"

# Top-level subcommands
complete -c ipatool -n "__ipatool_needs_command" -a auth -d "Manage Apple ID accounts and credentials"
complete -c ipatool -n "__ipatool_needs_command" -a search -d "Search the App Store catalog"
complete -c ipatool -n "__ipatool_needs_command" -a purchase -d "Claim a free App Store license"
complete -c ipatool -n "__ipatool_needs_command" -a download -d "Download an App Store package (.ipa / .pkg)"
complete -c ipatool -n "__ipatool_needs_command" -a version -d "List or inspect historical app versions"
complete -c ipatool -n "__ipatool_needs_command" -a install -d "Wirelessly install a local IPA over LAN via QR code"
complete -c ipatool -n "__ipatool_needs_command" -a completions -d "Generate shell completion scripts"

# auth subcommands
complete -c ipatool -n "__ipatool_using_exact_subcommand auth" -a login -d "Sign in to an Apple ID account"
complete -c ipatool -n "__ipatool_using_exact_subcommand auth" -a "list ls" -d "List all saved Apple ID accounts"
complete -c ipatool -n "__ipatool_using_exact_subcommand auth" -a "switch use" -d "Switch active default Apple ID account"
complete -c ipatool -n "__ipatool_using_exact_subcommand auth" -a info -d "Display saved Apple ID account details"
complete -c ipatool -n "__ipatool_using_exact_subcommand auth" -a alias -d "Set or clear an account alias"
complete -c ipatool -n "__ipatool_using_exact_subcommand auth" -a "revoke logout" -d "Sign out and remove saved credentials"

complete -c ipatool -n "__ipatool_using_subcommand auth login" -l email -r -d "Apple ID email"
complete -c ipatool -n "__ipatool_using_subcommand auth login" -l password -r -d "Apple ID password"
complete -c ipatool -n "__ipatool_using_subcommand auth login" -l auth-code -r -d "6-digit 2FA verification code"
complete -c ipatool -n "__ipatool_using_subcommand auth login" -l alias -r -d "Profile alias"
complete -c ipatool -n "__ipatool_using_subcommand auth login" -l no-switch -d "Keep current active account unchanged"

for action in switch use info alias revoke logout
    complete -c ipatool -n "__ipatool_using_exact_subcommand auth $action" -a "(__ipatool_accounts)" -d "Saved account"
end
complete -c ipatool -n "__ipatool_using_subcommand auth alias" -l unset -d "Clear existing alias"
complete -c ipatool -n "__ipatool_using_subcommand auth revoke; or __ipatool_using_subcommand auth logout" -l all -d "Remove all saved accounts"

# search / purchase / download / version / install / completions
complete -c ipatool -n "__ipatool_using_subcommand search" -s l -l limit -r -d "Maximum results"
complete -c ipatool -n "__ipatool_using_subcommand search" -s p -l platform -r -a "iphone ipad tvos macos visionos" -d "Target platform"
complete -c ipatool -n "__ipatool_using_subcommand search" -l country -r -d "App Store country code"

complete -c ipatool -n "__ipatool_using_subcommand purchase" -s b -l bundle-identifier -r -d "App bundle identifier"
complete -c ipatool -n "__ipatool_using_subcommand purchase" -s p -l platform -r -a "iphone ipad tvos macos visionos" -d "Target platform"
complete -c ipatool -n "__ipatool_using_subcommand purchase" -l accept-terms -d "Accept pending App Store terms if required"

complete -c ipatool -n "__ipatool_using_subcommand download" -s b -l bundle-identifier -r -d "App bundle identifier"
complete -c ipatool -n "__ipatool_using_subcommand download" -s i -l app-id -r -d "Numeric App ID"
complete -c ipatool -n "__ipatool_using_subcommand download" -l version-id -r -d "Historical external version ID"
complete -c ipatool -n "__ipatool_using_subcommand download" -s o -l output -r -F -d "Output file path"
complete -c ipatool -n "__ipatool_using_subcommand download" -l purchase -d "Auto-claim free license if needed"
complete -c ipatool -n "__ipatool_using_subcommand download" -l accept-terms -d "Accept pending App Store terms if required"
complete -c ipatool -n "__ipatool_using_subcommand download" -s p -l platform -r -a "iphone ipad tvos macos visionos" -d "Target platform"

complete -c ipatool -n "__ipatool_using_exact_subcommand version" -a list -d "List historical external version IDs"
complete -c ipatool -n "__ipatool_using_exact_subcommand version" -a meta -d "Inspect version metadata"
complete -c ipatool -n "__ipatool_using_subcommand version list; or __ipatool_using_subcommand version meta" -s i -l app-id -r -d "Numeric App ID"
complete -c ipatool -n "__ipatool_using_subcommand version list; or __ipatool_using_subcommand version meta" -s b -l bundle-identifier -r -d "App bundle identifier"
complete -c ipatool -n "__ipatool_using_subcommand version list; or __ipatool_using_subcommand version meta" -s p -l platform -r -a "iphone ipad tvos macos visionos" -d "Target platform"
complete -c ipatool -n "__ipatool_using_subcommand version meta" -l version-id -r -d "Historical external version ID"

complete -c ipatool -n "__ipatool_using_subcommand install" -F -d "Local .ipa file"
complete -c ipatool -n "__ipatool_using_subcommand install" -l host -r -d "Override advertised LAN IP or hostname"
complete -c ipatool -n "__ipatool_using_subcommand install" -s p -l port -r -d "TCP port"
complete -c ipatool -n "__ipatool_using_subcommand install" -l once -d "Exit after first completed IPA transfer"

complete -c ipatool -n "__ipatool_using_exact_subcommand completions" -a "bash zsh fish" -d "Target shell"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_account_candidates_sorts_deduplicates_and_excludes_secrets() {
        let json = r#"{
            "schema_version": 1,
            "active_account_id": "1001",
            "accounts": [
                {
                    "id": "2002",
                    "alias": "us",
                    "email": "bob@example.com",
                    "password": "NEVER_IN_INDEX_OR_OUTPUT",
                    "password_token": "SECRET_TOKEN"
                },
                {
                    "id": "1001",
                    "alias": "jp",
                    "email": "alice@example.jp"
                },
                {
                    "id": "3003",
                    "alias": null,
                    "email": "bob@example.com"
                }
            ]
        }"#;

        let out = collect_account_candidates_from_json(json);
        assert_eq!(
            out,
            vec![
                "jp".to_string(),
                "us".to_string(),
                "alice@example.jp".to_string(),
                "bob@example.com".to_string(),
            ]
        );
    }

    #[test]
    fn collect_account_candidates_handles_invalid_json_silently() {
        assert!(collect_account_candidates_from_json("").is_empty());
        assert!(collect_account_candidates_from_json("{invalid").is_empty());
        assert!(collect_account_candidates_from_json("{}").is_empty());
    }
}
