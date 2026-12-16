//! Accounts page logic: port of apps/web/src/panels/accounts/accountsLogic.ts
//! plus the dockerconfigjson helpers it uses from packages/k8s
//! (dockerconfigjson.ts) and the GitHub account Secret from gitSources.ts.
//!
//! Every registry account is a `kubernetes.io/dockerconfigjson` Secret; the
//! list is derived live from the secrets watch. Only "which row is default"
//! is local state.
//!
//! SECURITY: nothing here logs, and no function returns or embeds a password
//! except `apply_yaml`, whose output goes only to `kubectl apply -f -` on
//! stdin. The confirm sheet shows `preview_yaml`, which masks
//! `.dockerconfigjson` as `[hidden]`.

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::Value;

pub const MANAGED_BY_LABEL: &str = "app.kubernetes.io/managed-by";
pub const MANAGED_BY_VALUE: &str = "rigel";
pub const DOCKERCONFIGJSON_TYPE: &str = "kubernetes.io/dockerconfigjson";
pub const DOCKERCONFIGJSON_KEY: &str = ".dockerconfigjson";
/// Canonical Docker Hub auth key; Hub aliases normalize to it.
pub const DOCKER_HUB_KEY: &str = "https://index.docker.io/v1/";

pub const DEFAULT_REGISTRY: &str = "docker.io";
pub const DEFAULT_SECRET_NAME: &str = "rigel-dockerhub";
pub const DEFAULT_NAMESPACE: &str = "default";

pub const EMPTY_STATE_MESSAGE: &str =
    "No accounts yet. Add a Docker Hub (or ghcr/quay) account so installs pull authenticated and avoid rate limits.";

/// The account-level GitHub PAT Secret (gitSources.ts GITHUB_SECRET).
pub const GITHUB_SECRET: &str = "rigel-github";
/// Classic PAT with the `repo` scope (covers clone/push + opening PRs).
pub const GITHUB_TOKEN_URL: &str = "https://github.com/settings/tokens/new?description=Rigel&scopes=repo";

/// A registry account as displayed in the list (derived from a cluster Secret).
#[derive(Clone, Debug, PartialEq)]
pub struct RegistryAccount {
    /// Stable id: `namespace/secretName`.
    pub id: String,
    pub registry: String,
    pub username: String,
    pub secret_name: String,
    pub source_namespace: String,
    /// true = the Secret carries the rigel managed-by label; false = referenced.
    pub managed: bool,
    /// Auto-attached to installs; at most one per context (local state).
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddMode {
    Create,
    Reference,
}

/// The form state shared by both add modes.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountForm {
    pub mode: AddMode,
    pub registry: String,
    pub username: String,
    /// Access token / password, create mode only. Never logged or previewed.
    pub password: String,
    pub secret_name: String,
    pub namespace: String,
    pub make_default: bool,
}

pub fn empty_form() -> AccountForm {
    AccountForm {
        mode: AddMode::Create,
        registry: DEFAULT_REGISTRY.into(),
        username: String::new(),
        password: String::new(),
        secret_name: DEFAULT_SECRET_NAME.into(),
        namespace: DEFAULT_NAMESPACE.into(),
        make_default: false,
    }
}

// ── base64 (UTF-8, forgiving decode like atob) ────────────────────────────

const FORGIVING: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true),
);

pub fn base64_encode(input: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(input.as_bytes())
}

/// Decode to UTF-8 (lossy); whitespace is ignored. None on malformed input.
pub fn base64_decode(input: &str) -> Option<String> {
    let s: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    FORGIVING.decode(s.as_bytes()).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

// ── dockerconfigjson ───────────────────────────────────────────────────────

/// Docker Hub and its aliases collapse to `DOCKER_HUB_KEY`; any other host is
/// used verbatim (trimmed).
pub fn normalize_registry_key(registry: &str) -> String {
    let trimmed = registry.trim();
    let no_scheme = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://")).unwrap_or(trimmed);
    let bare = no_scheme.split('/').next().unwrap_or("").to_lowercase();
    if matches!(bare.as_str(), "docker.io" | "index.docker.io" | "registry-1.docker.io") {
        return DOCKER_HUB_KEY.into();
    }
    trimmed.into()
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// The base64 `.dockerconfigjson` value for one credential. Field order
/// matches JSON.stringify in the web app so both produce the same bytes.
pub fn build_docker_config_json(registry: &str, username: &str, password: &str) -> String {
    let key = normalize_registry_key(registry);
    let auth = base64_encode(&format!("{username}:{password}"));
    let json = format!(
        "{{\"auths\":{{{}:{{\"username\":{},\"password\":{},\"auth\":{}}}}}}}",
        json_str(&key),
        json_str(username),
        json_str(password),
        json_str(&auth)
    );
    base64_encode(&json)
}

/// Map an auth key back to a friendly hostname for display.
pub fn display_registry(key: &str) -> String {
    if key == DOCKER_HUB_KEY { "docker.io".into() } else { key.into() }
}

/// The `auths` entries of a dockerconfigjson document, in document order
/// (JavaScript's Object.keys order), so "the first auth key" matches Electron.
fn auths_in_order(json: &str) -> Option<Vec<(String, Value)>> {
    use serde::de::{Deserializer, MapAccess, Visitor};
    struct Ordered;
    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<(String, Value)>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
            let mut v = Vec::new();
            while let Some((k, x)) = m.next_entry::<String, Value>()? {
                v.push((k, x));
            }
            Ok(v)
        }
    }
    let root: Value = serde_json::from_str(json).ok()?;
    let auths = root.get("auths")?;
    if !auths.is_object() {
        return Some(Vec::new());
    }
    // Re-read the auths object from the raw text to keep key order.
    let mut de = serde_json::Deserializer::from_str(json);
    struct Root;
    impl<'de> Visitor<'de> for Root {
        type Value = Option<Vec<(String, Value)>>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
            let mut out = None;
            while let Some(k) = m.next_key::<String>()? {
                if k == "auths" {
                    // Later duplicates win, as with JSON.parse.
                    out = Some(m.next_value_seed(OrderedSeed)?);
                } else {
                    m.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(out)
        }
    }
    struct OrderedSeed;
    impl<'de> serde::de::DeserializeSeed<'de> for OrderedSeed {
        type Value = Vec<(String, Value)>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_map(Ordered)
        }
    }
    de.deserialize_map(Root).ok().flatten()
}

/// `(registry, username)` for display from a dockerconfigjson Secret. None when
/// the Secret is the wrong type, has no decodable payload or no auth entries.
/// Never returns the password.
pub fn extract_registry_from_secret(secret: &Value) -> Option<(String, String)> {
    if secret["type"].as_str() != Some(DOCKERCONFIGJSON_TYPE) {
        return None;
    }
    let encoded = secret["data"][DOCKERCONFIGJSON_KEY].as_str()?;
    let json = base64_decode(encoded)?;
    let auths = auths_in_order(&json)?;
    let (key, entry) = auths.into_iter().next()?;
    let mut username = entry["username"].as_str().unwrap_or("").to_string();
    if username.is_empty() {
        if let Some(decoded) = entry["auth"].as_str().filter(|a| !a.is_empty()).and_then(base64_decode) {
            if let Some(i) = decoded.find(':') {
                username = decoded[..i].to_string();
            }
        }
    }
    Some((display_registry(&key), username))
}

/// True when `name` is a valid DNS-1123 subdomain (at most 253 chars).
pub fn is_valid_dns1123_subdomain(name: &str) -> bool {
    if name.is_empty() || name.len() > 253 {
        return false;
    }
    name.split('.').all(|label| {
        let b = label.as_bytes();
        let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        !b.is_empty() && alnum(b[0]) && alnum(b[b.len() - 1]) && b.iter().all(|&c| alnum(c) || c == b'-')
    })
}

// ── derivation: cluster Secrets -> account list ───────────────────────────

/// Stable id for an account row: `namespace/secretName`.
pub fn account_id(secret_name: &str, namespace: &str) -> String {
    format!("{namespace}/{secret_name}")
}

/// Keep dockerconfigjson Secrets that decode to at least one auth entry;
/// `default_id` marks the default row. Sorted by namespace, then name.
pub fn accounts_from_secrets<'a>(secrets: impl IntoIterator<Item = &'a Value>, default_id: Option<&str>) -> Vec<RegistryAccount> {
    let mut out: Vec<RegistryAccount> = secrets
        .into_iter()
        .filter(|s| s["type"].as_str() == Some(DOCKERCONFIGJSON_TYPE))
        .filter_map(|s| {
            let (registry, username) = extract_registry_from_secret(s)?;
            let secret_name = s["metadata"]["name"].as_str().unwrap_or("").to_string();
            let source_namespace = s["metadata"]["namespace"].as_str().unwrap_or(DEFAULT_NAMESPACE).to_string();
            let id = account_id(&secret_name, &source_namespace);
            Some(RegistryAccount {
                is_default: Some(id.as_str()) == default_id,
                id,
                registry,
                username,
                secret_name,
                source_namespace,
                managed: s["metadata"]["labels"][MANAGED_BY_LABEL].as_str() == Some(MANAGED_BY_VALUE),
            })
        })
        .collect();
    out.sort_by(|a, b| a.source_namespace.cmp(&b.source_namespace).then_with(|| a.secret_name.cmp(&b.secret_name)));
    out
}

// ── validation ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldErrors {
    pub registry: Option<&'static str>,
    pub username: Option<&'static str>,
    pub password: Option<&'static str>,
    pub secret_name: Option<&'static str>,
    pub namespace: Option<&'static str>,
}

impl FieldErrors {
    pub fn is_empty(&self) -> bool {
        *self == FieldErrors::default()
    }
}

/// Registry, secret name and namespace must be non-empty (trimmed); the
/// access token is required only in create mode; the secret name must be a
/// valid DNS-1123 subdomain.
pub fn validate_form(form: &AccountForm) -> FieldErrors {
    let mut e = FieldErrors::default();
    if form.registry.trim().is_empty() {
        e.registry = Some("Registry cannot be empty");
    }
    if form.secret_name.trim().is_empty() {
        e.secret_name = Some("Secret name cannot be empty");
    } else if !is_valid_dns1123_subdomain(form.secret_name.trim()) {
        e.secret_name = Some("Must be a valid DNS-1123 subdomain (lowercase letters, digits, '-', '.')");
    }
    if form.namespace.trim().is_empty() {
        e.namespace = Some("Namespace cannot be empty");
    }
    if form.mode == AddMode::Create && form.password.trim().is_empty() {
        e.password = Some("Access token is required");
    }
    e
}

pub fn is_form_valid(form: &AccountForm) -> bool {
    validate_form(form).is_empty()
}

// ── YAML for preview (masked) and apply (unmasked) ─────────────────────────

fn secret_yaml(form: &AccountForm, mask: bool) -> String {
    let name = form.secret_name.trim();
    let namespace = form.namespace.trim();
    let payload =
        if mask { "[hidden]".to_string() } else { build_docker_config_json(form.registry.trim(), &form.username, &form.password) };
    [
        "apiVersion: v1".to_string(),
        "kind: Secret".into(),
        "metadata:".into(),
        format!("  name: {name}"),
        format!("  namespace: {namespace}"),
        "  labels:".into(),
        format!("    {MANAGED_BY_LABEL}: {MANAGED_BY_VALUE}"),
        "type: kubernetes.io/dockerconfigjson".into(),
        "data:".into(),
        format!("  .dockerconfigjson: {payload}"),
        String::new(),
    ]
    .join("\n")
}

/// YAML for the preview and the confirm sheet: `.dockerconfigjson` masked.
pub fn preview_yaml(form: &AccountForm) -> String {
    secret_yaml(form, true)
}

/// YAML for `kubectl apply -f -`: carries the real credential.
pub fn apply_yaml(form: &AccountForm) -> String {
    secret_yaml(form, false)
}

/// Reference mode's read-only check that the Secret exists.
pub fn verify_args(form: &AccountForm) -> Vec<String> {
    vec!["get".into(), "secret".into(), form.secret_name.trim().into(), "-n".into(), form.namespace.trim().into()]
}

// ── default-account toggling (local state only, no kubectl) ───────────────

/// The next default id when "Set default" is pressed on `target_id`.
pub fn set_default_id(_current: Option<&str>, target_id: &str) -> Option<String> {
    Some(target_id.to_string())
}

/// After an add: the new account becomes default when the user asked, or
/// when it is the only account.
pub fn default_id_after_add(current: Option<&str>, new_id: &str, make_default: bool, existing_count: usize) -> Option<String> {
    if make_default || existing_count == 0 {
        return Some(new_id.to_string());
    }
    current.map(str::to_string)
}

/// Drop the default when its account is removed from the list.
pub fn default_id_after_delete(current: Option<&str>, removed_id: &str) -> Option<String> {
    current.filter(|c| *c != removed_id).map(str::to_string)
}

// ── GitHub connection (source control) ─────────────────────────────────────

/// Connection status from the `rigel-github` Secret: (connected, login).
pub fn github_status(secret: Option<&Value>) -> (bool, Option<String>) {
    let Some(s) = secret else { return (false, None) };
    let dec = |k: &str| s["data"][k].as_str().and_then(base64_decode);
    (dec("token").is_some(), dec("login"))
}

fn github_secret_yaml(namespace: &str, token: &str, login: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: {GITHUB_SECRET}\n  namespace: {namespace}\n  labels:\n    {MANAGED_BY_LABEL}: {MANAGED_BY_VALUE}\ntype: Opaque\nstringData:\n  token: {}\n  login: {}\n",
        json_str(token),
        json_str(login)
    )
}

/// The account Secret that stores the PAT (githubSecretJSON), for apply.
pub fn github_secret_apply(namespace: &str, token: &str, login: &str) -> String {
    github_secret_yaml(namespace, token, login)
}

/// The same Secret with the token masked, for the confirm sheet.
pub fn github_secret_preview(namespace: &str, login: &str) -> String {
    github_secret_yaml(namespace, "[hidden]", login).replace("\"[hidden]\"", "[hidden]")
}

/// Parse `curl -w '\n%{http_code}'` output from GET /user into the login, or
/// the error Electron shows (GitHub's message, else "GitHub <status>").
pub fn parse_github_user(output: &str) -> Result<String, String> {
    let (body, code) = output.rsplit_once('\n').unwrap_or(("", output));
    let status: u16 = code.trim().parse().unwrap_or(0);
    let j: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(j["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("GitHub {status}")));
    }
    j["login"].as_str().filter(|l| !l.is_empty()).map(str::to_string).ok_or_else(|| "invalid token".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn docker_secret(name: &str, ns: &str, registry: &str, user: &str, pw: &str, managed: bool) -> Value {
        let labels = if managed { json!({ MANAGED_BY_LABEL: MANAGED_BY_VALUE }) } else { json!({}) };
        json!({
            "metadata": {"name": name, "namespace": ns, "uid": format!("{ns}/{name}"), "labels": labels},
            "type": DOCKERCONFIGJSON_TYPE,
            "data": {".dockerconfigjson": build_docker_config_json(registry, user, pw)},
        })
    }

    // ── list derivation ──

    #[test]
    fn maps_dockerconfigjson_secrets_to_accounts() {
        let s = [docker_secret("rigel-dockerhub", "default", "docker.io", "alice", "tok", true)];
        let a = accounts_from_secrets(&s, None);
        assert_eq!(a.len(), 1);
        assert_eq!(
            a[0],
            RegistryAccount {
                id: "default/rigel-dockerhub".into(),
                registry: "docker.io".into(),
                username: "alice".into(),
                secret_name: "rigel-dockerhub".into(),
                source_namespace: "default".into(),
                managed: true,
                is_default: false,
            }
        );
    }

    #[test]
    fn ignores_non_dockerconfigjson_and_undecodable_secrets() {
        let s = [
            json!({"metadata": {"name": "opaque", "namespace": "default"}, "type": "Opaque", "data": {"a": base64_encode("b")}}),
            json!({"metadata": {"name": "tls", "namespace": "default"}, "type": "kubernetes.io/tls", "data": {}}),
            json!({"metadata": {"name": "garbage", "namespace": "default"}, "type": DOCKERCONFIGJSON_TYPE, "data": {".dockerconfigjson": base64_encode("not json")}}),
            docker_secret("good", "default", "ghcr.io", "bob", "pw", true),
        ];
        let names: Vec<_> = accounts_from_secrets(&s, None).into_iter().map(|a| a.secret_name).collect();
        assert_eq!(names, vec!["good"]);
    }

    #[test]
    fn flags_referenced_secrets() {
        let s = [docker_secret("ref", "default", "quay.io", "carol", "pw", false)];
        assert!(!accounts_from_secrets(&s, None)[0].managed);
    }

    #[test]
    fn marks_the_default_row() {
        let s = [docker_secret("a", "default", "docker.io", "u", "p", true), docker_secret("b", "default", "ghcr.io", "u", "p", true)];
        let id = account_id("b", "default");
        let a = accounts_from_secrets(&s, Some(&id));
        assert!(a.iter().find(|x| x.secret_name == "b").unwrap().is_default);
        assert!(!a.iter().find(|x| x.secret_name == "a").unwrap().is_default);
    }

    #[test]
    fn never_exposes_the_password() {
        let s = [docker_secret("s", "default", "ghcr.io", "alice", "topsecret", true)];
        assert!(!format!("{:?}", accounts_from_secrets(&s, None)).contains("topsecret"));
    }

    #[test]
    fn sorts_by_namespace_then_name() {
        let s = [
            docker_secret("z", "alpha", "docker.io", "u", "p", true),
            docker_secret("a", "beta", "docker.io", "u", "p", true),
            docker_secret("m", "alpha", "docker.io", "u", "p", true),
        ];
        let ids: Vec<_> = accounts_from_secrets(&s, None).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, vec!["alpha/m", "alpha/z", "beta/a"]);
    }

    #[test]
    fn username_falls_back_to_auth_and_first_key_wins() {
        let json = format!(
            "{{\"auths\":{{\"zz.example\":{{\"auth\":\"{}\"}},\"aa.example\":{{\"username\":\"x\"}}}}}}",
            base64_encode("dave:pw")
        );
        let s = json!({"metadata": {"name": "n", "namespace": "ns"}, "type": DOCKERCONFIGJSON_TYPE, "data": {".dockerconfigjson": base64_encode(&json)}});
        assert_eq!(extract_registry_from_secret(&s), Some(("zz.example".into(), "dave".into())));
        let empty = json!({"metadata": {"name": "n"}, "type": DOCKERCONFIGJSON_TYPE, "data": {".dockerconfigjson": base64_encode("{\"auths\":{}}")}});
        assert_eq!(extract_registry_from_secret(&empty), None);
    }

    #[test]
    fn docker_hub_aliases_normalize() {
        for r in ["docker.io", "https://index.docker.io/v1/", "registry-1.docker.io", " Docker.IO "] {
            assert_eq!(normalize_registry_key(r), DOCKER_HUB_KEY, "{r}");
        }
        assert_eq!(normalize_registry_key(" ghcr.io "), "ghcr.io");
        assert_eq!(display_registry(DOCKER_HUB_KEY), "docker.io");
    }

    #[test]
    fn config_json_matches_the_web_byte_layout() {
        let b = build_docker_config_json("ghcr.io", "alice", "pw");
        let auth = base64_encode("alice:pw");
        assert_eq!(
            base64_decode(&b).unwrap(),
            format!("{{\"auths\":{{\"ghcr.io\":{{\"username\":\"alice\",\"password\":\"pw\",\"auth\":\"{auth}\"}}}}}}")
        );
    }

    // ── validation ──

    #[test]
    fn create_mode_requires_fields_and_token() {
        let f = AccountForm { registry: "  ".into(), secret_name: " ".into(), namespace: "".into(), password: "".into(), ..empty_form() };
        let e = validate_form(&f);
        assert!(e.registry.is_some() && e.secret_name.is_some() && e.namespace.is_some() && e.password.is_some());
    }

    #[test]
    fn create_mode_valid_form_passes() {
        assert!(is_form_valid(&AccountForm { username: "alice".into(), password: "tok".into(), ..empty_form() }));
    }

    #[test]
    fn reference_mode_token_not_required() {
        let f = AccountForm { mode: AddMode::Reference, password: "".into(), secret_name: "existing-secret".into(), ..empty_form() };
        assert!(validate_form(&f).password.is_none());
        assert!(is_form_valid(&f));
    }

    #[test]
    fn rejects_non_dns1123_secret_name() {
        assert!(validate_form(&AccountForm { password: "t".into(), secret_name: "Bad_Name".into(), ..empty_form() }).secret_name.is_some());
        assert!(is_valid_dns1123_subdomain("a.b-c.d1"));
        for bad in ["-a", "a-", "a..b", ".a", "A", &"a".repeat(254)] {
            assert!(!is_valid_dns1123_subdomain(bad), "{bad}");
        }
    }

    // ── YAML ──

    #[test]
    fn preview_masks_and_never_leaks_the_token() {
        let f = AccountForm { username: "alice".into(), password: "supersecret".into(), ..empty_form() };
        let y = preview_yaml(&f);
        assert!(y.contains(".dockerconfigjson: [hidden]"));
        assert!(!y.contains("supersecret"));
        assert!(y.contains(&format!("{MANAGED_BY_LABEL}: {MANAGED_BY_VALUE}")));
        assert!(y.contains("type: kubernetes.io/dockerconfigjson"));
    }

    #[test]
    fn apply_yaml_carries_the_real_credential() {
        let f = AccountForm { username: "alice".into(), password: "supersecret".into(), ..empty_form() };
        let y = apply_yaml(&f);
        assert!(!y.contains("[hidden]"));
        let line = y.lines().find(|l| l.contains(".dockerconfigjson:")).unwrap();
        let decoded = base64_decode(line.split(".dockerconfigjson:").nth(1).unwrap().trim()).unwrap();
        assert!(decoded.contains("alice"));
        assert!(decoded.contains(&base64_encode("alice:supersecret")));
        assert!(decoded.contains(DOCKER_HUB_KEY));
    }

    #[test]
    fn verify_is_a_read_only_get() {
        let f = AccountForm { secret_name: " pull ".into(), namespace: "apps".into(), ..empty_form() };
        assert_eq!(verify_args(&f).join(" "), "get secret pull -n apps");
    }

    // ── default toggling ──

    #[test]
    fn default_id_helpers() {
        assert_eq!(set_default_id(Some("default/a"), "default/b").as_deref(), Some("default/b"));
        assert_eq!(default_id_after_add(Some("default/a"), "default/b", true, 1).as_deref(), Some("default/b"));
        assert_eq!(default_id_after_add(None, "default/a", false, 0).as_deref(), Some("default/a"));
        assert_eq!(default_id_after_add(Some("default/a"), "default/b", false, 1).as_deref(), Some("default/a"));
        assert_eq!(default_id_after_delete(Some("default/a"), "default/a"), None);
        assert_eq!(default_id_after_delete(Some("default/a"), "default/b").as_deref(), Some("default/a"));
    }

    // ── GitHub ──

    #[test]
    fn github_secret_and_status() {
        let y = github_secret_apply("default", "ghp_x", "octocat");
        assert!(y.contains("name: rigel-github") && y.contains("token: \"ghp_x\"") && y.contains("login: \"octocat\""));
        let p = github_secret_preview("default", "octocat");
        assert!(p.contains("token: [hidden]") && !p.contains("ghp_x"));
        let s = json!({"data": {"token": base64_encode("ghp_x"), "login": base64_encode("octocat")}});
        assert_eq!(github_status(Some(&s)), (true, Some("octocat".into())));
        assert_eq!(github_status(None), (false, None));
    }

    #[test]
    fn github_user_response() {
        assert_eq!(parse_github_user("{\"login\":\"octocat\"}\n200"), Ok("octocat".into()));
        assert_eq!(parse_github_user("{\"message\":\"Bad credentials\"}\n401"), Err("Bad credentials".into()));
        assert_eq!(parse_github_user("\n502"), Err("GitHub 502".into()));
    }
}
