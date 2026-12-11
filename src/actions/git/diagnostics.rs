//! Git diagnostics must not echo arbitrary configuration or transport credentials.

pub(crate) fn display_key(key: &str) -> String {
    let Some((section, rest)) = key.split_once('.') else {
        return key.into();
    };
    let Some((subsection, variable)) = rest.rsplit_once('.') else {
        return key.into();
    };
    // Subsections can embed credentials even when the setting value is omitted.
    if matches!(
        section.to_ascii_lowercase().as_str(),
        "url" | "http" | "credential"
    ) || subsection.contains("://")
        || subsection.contains('@')
    {
        format!("{section}.<redacted>.{variable}")
    } else {
        key.into()
    }
}

/// Show a setting's value without echoing credentials.
pub(crate) fn display_value(key: &str, value: &str) -> String {
    let section = key.split('.').next().unwrap_or_default();
    // These sections hold URLs, tokens and helper commands whatever the variable is.
    if matches!(
        section.to_ascii_lowercase().as_str(),
        "url" | "http" | "credential"
    ) {
        return "<redacted>".into();
    }
    redact_urls(value)
}

/// Remove user information, query strings and fragments from URLs in `text`,
/// and the user from scp-style addresses (`git@host:path`).
pub(crate) fn redact_urls(text: &str) -> String {
    let mut result = String::new();
    let mut token = String::new();
    for character in text.chars() {
        // Quotes and brackets commonly wrap a URL inside a library message.
        if character.is_whitespace() || "'\"<>()[]".contains(character) {
            result.push_str(&redact_token(&token));
            token.clear();
            result.push(character);
        } else {
            token.push(character);
        }
    }
    result.push_str(&redact_token(&token));
    result
}

fn redact_token(token: &str) -> String {
    if let Some((scheme, rest)) = token.split_once("://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        // The last `@` separates user information, which may itself contain one.
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let tail = tail.split(['?', '#']).next().unwrap_or_default();
        return format!("{scheme}://{host}{tail}");
    }
    if let Some((user, host)) = token.split_once('@')
        && !user.contains(['/', ':'])
    {
        return host.to_owned();
    }
    token.to_owned()
}

/// Describe a failed network operation with a message that is safe to print.
///
/// The class and code alone are ambiguous: `Ssh`/`Eof` covers a refused key,
/// a closed connection and an unknown host. The library message says which, so
/// keep its first line once URLs and control characters are removed.
pub(crate) fn network_error(operation: &str, url: &str, error: &git2::Error) -> anyhow::Error {
    let message = crate::ui::style::label(error.message().lines().next().unwrap_or_default());
    let message: String = redact_urls(&message).chars().take(200).collect();
    let hint = match (error.class(), error.code()) {
        (git2::ErrorClass::Ssh, git2::ErrorCode::Auth) => {
            " — check that an SSH key or agent grants access to this repository"
        }
        (git2::ErrorClass::Http, git2::ErrorCode::Auth) => {
            " — check the credentials configured for this host"
        }
        _ => "",
    };
    anyhow::anyhow!(
        "{operation} {}: {message} ({:?}, {:?}){hint}",
        redact_urls(url),
        error.class(),
        error.code(),
    )
}

pub(crate) fn operation_error(operation: &str, error: git2::Error) -> anyhow::Error {
    // libgit2 messages may include rejected URLs, keys, or values. Keep structured causes.
    anyhow::anyhow!("{operation} ({:?}, {:?})", error.class(), error.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_loses_its_password_and_query_token() {
        assert_eq!(
            redact_urls("cannot reach https://user:s3cret@example.com/org/repo.git?token=abc#x"),
            "cannot reach https://example.com/org/repo.git"
        );
    }

    #[test]
    fn an_scp_style_address_loses_its_user() {
        assert_eq!(
            redact_urls("fetching git@github.com:org/repo.git"),
            "fetching github.com:org/repo.git"
        );
    }

    #[test]
    fn a_quoted_url_keeps_its_quotes_and_loses_its_credentials() {
        assert_eq!(
            redact_urls("failed 'ssh://git:pw@host/r.git' now"),
            "failed 'ssh://host/r.git' now"
        );
    }

    #[test]
    fn a_network_error_keeps_only_the_first_message_line_without_credentials() {
        let error = git2::Error::new(
            git2::ErrorCode::GenericError,
            git2::ErrorClass::Ssh,
            "failed to reach https://u:p@h.example/r.git\nsecond line with detail",
        );
        let text = network_error("cannot fetch from", "git@h.example:r.git", &error).to_string();
        assert!(text.contains("cannot fetch from h.example:r.git"));
        assert!(text.contains("https://h.example/r.git"));
        assert!(!text.contains("p@"));
        assert!(!text.contains("second line"));
        assert!(text.contains("(Ssh, GenericError)"));
    }

    #[test]
    fn a_value_in_a_credential_section_is_hidden() {
        assert_eq!(
            display_value("credential.helper", "store --file x"),
            "<redacted>"
        );
        assert_eq!(display_value("core.bare", "false"), "false");
    }
}
