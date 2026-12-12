//! `dashpost setup`: skriver färdiga filer för en installation (systemd, nginx, webbfiler, skript och en
//! installationsguide) till en katalog. Rör inte systemet: installationen görs av en människa med sudo.

use crate::assets::ASSETS;
use std::fs;
use std::path::Path;

pub struct Opts {
    /// Sajtens origin, t.ex. `https://example.com`.
    pub origin: String,
    /// Tjänsteanvändare.
    pub user: String,
    /// Versionslagret; måste sluta på `/dashboard` (nginx `root` är katalogen ovanför).
    pub root: String,
    /// Var binärer, webbfiler och skript installeras.
    pub prefix: String,
}

fn safe_path(p: &str) -> bool {
    p.starts_with('/')
        && p.len() > 1
        && !p.ends_with('/')
        && !p.split('/').any(|s| s == ".." || s == ".")
        && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}

pub fn validate(o: &Opts) -> Result<(), String> {
    let host = o.origin.strip_prefix("https://").ok_or("--origin måste börja med https://")?;
    let (name, port) = host.split_once(':').unwrap_or((host, ""));
    if name.is_empty()
        || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("--origin: ogiltig origin {:?} (t.ex. https://example.com, utan sökväg)", o.origin));
    }
    let u = o.user.as_bytes();
    if u.is_empty() || u.len() > 32 || !(u[0].is_ascii_lowercase() || u[0] == b'_')
        || !u.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(b))
    {
        return Err(format!("--user: ogiltigt användarnamn {:?}", o.user));
    }
    if !safe_path(&o.root) || !o.root.ends_with("/dashboard") || o.root == "/dashboard" {
        return Err(format!("--root: måste vara en absolut sökväg som slutar på /dashboard, inte {:?}", o.root));
    }
    if !safe_path(&o.prefix) {
        return Err(format!("--prefix: ogiltig sökväg {:?}", o.prefix));
    }
    Ok(())
}

fn asset(path: &str) -> String {
    String::from_utf8(crate::assets::get(path).unwrap_or_else(|| panic!("{path} saknas i binären")).to_vec())
        .expect("mallarna är UTF-8")
}

fn render(o: &Opts, path: &str) -> String {
    let home = format!("/var/lib/{}", o.user);
    let parent = o.root.strip_suffix("/dashboard").unwrap_or(&o.root);
    asset(path)
        .replace("https://example.com", &o.origin)
        .replace("User=dashpost", &format!("User={}", o.user))
        .replace("/var/www/dashpost/dashboard", &o.root)
        .replace("root /var/www/dashpost;", &format!("root {parent};"))
        .replace("/opt/dashpost", &o.prefix)
        .replace("/var/lib/dashpost", &home)
}

fn guide(o: &Opts) -> String {
    let Opts { origin, user, root, prefix } = o;
    let home = format!("/var/lib/{user}");
    format!(
        r#"# Installera dashpost för {origin}

Skapat av `dashpost setup`. Granska filerna innan du kör kommandona. Inget här har ändrat systemet.
Krav: nginx med TLS för {origin}, rsync, och ett rootcard-konto att logga in med.

```sh
# 1. Tjänsteanvändare och lager (nginx behöver bara läsa).
sudo useradd --system --home-dir {home} --create-home --shell /usr/sbin/nologin {user}
sudo install -d -o {user} -g {user} -m 755 {root}

# 2. Binärer, webbfiler och skript (från den här katalogen).
sudo install -D -m 755 "$(command -v dashpost)" "$(command -v dashpost-auth)" -t {prefix}/bin
sudo install -m 755 bin/dashpost-push bin/dashpost-publish -t {prefix}/bin
sudo cp -r web site examples {prefix}/

# 3. Vem får logga in: ett rootcard-konto-id per rad.
sudo install -d -o {user} -g {user} -m 700 {home}/.config/dashpost-auth
echo '<rootcard-konto-id>  # namn' | sudo -u {user} tee {home}/.config/dashpost-auth/allow

#    Inloggning med GitHub/Google i stället för eller utöver rootcard: se steg 8. Konton i allowlistan skrivs då
#    `github:<numeriskt id>` och `google:<sub>`. Nekade inloggningar loggas med id, så det går att kopiera därifrån.

# 4. Tjänsterna.
sudo cp systemd/dashpost.service systemd/dashpost-auth.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now dashpost dashpost-auth

# 5. nginx: zonen på http-nivå, och location-blocken i server-blocket för {origin}
#    (lägg `include /etc/nginx/snippets/dashpost.conf;` i server-blocket).
sudo cp nginx/dashpost-zone.conf /etc/nginx/conf.d/dashpost.conf
sudo cp nginx/dashpost-location.conf /etc/nginx/snippets/dashpost.conf
sudo nginx -t && sudo systemctl reload nginx

# 6. Ramverket och en första dashboard. Skriptet vägrar om /dashboard/ inte kräver inloggning.
sudo -u {user} env DASHPOST_ROOT={root} DASHPOST_SITE_URL={origin}/dashboard DASHPOST_SITE={prefix}/site \
  DASHPOST_BIN={prefix}/bin/dashpost {prefix}/bin/dashpost-publish hello {prefix}/examples/hello

# 7. En nyckel för att publicera utifrån (skrivs en gång). data = bara data/, full = allt.
sudo -u {user} {prefix}/bin/dashpost key new --name min-agent --scope hello --mode data --days 90
```

## 8. Valfritt: GitHub och Google

1. Skapa en OAuth-app. GitHub: Settings → Developer settings → OAuth Apps, callback
   `{origin}/dashboard/_auth/oauth/github/callback`. Google: Cloud Console → APIs & Services → Credentials →
   OAuth client ID (Web application), redirect URI `{origin}/dashboard/_auth/oauth/google/callback`.
2. Lägg hemligheten i en fil som bara tjänsten kan läsa:
   `sudo install -m 600 -o {user} /dev/stdin {home}/.config/dashpost-auth/github-secret` (klistra in, Ctrl-D).
3. Avkommentera raderna för leverantören i `/etc/systemd/system/dashpost-auth.service`, fyll i client id och kör
   `sudo systemctl daemon-reload && sudo systemctl restart dashpost-auth`.
4. Logga in en gång. Nekade konton loggas (`journalctl -u dashpost-auth`) som `github:<id>`. Lägg till raden i
   allowlistan, så gäller den direkt.

Kontroll:

- `curl -s -o /dev/null -w '%{{http_code}}' {origin}/dashboard/_api/v1/health` ska ge 204.
- `{origin}/dashboard/` ska skicka vidare till inloggningen.
- Publicera utifrån: `DASHPOST_URL={origin}/dashboard/_api/v1 DASHPOST_KEY=… dashpost-push --whoami`.

Granskningslogg: `{home}/.local/state/dashpost/audit.log`. Nycklar: `{home}/.config/dashpost/keys`.
"#
    )
}

/// Skriver allt till `out` (som måste saknas eller vara tom). Returnerar de skrivna filerna.
pub fn write(o: &Opts, out: &Path) -> Result<Vec<String>, String> {
    validate(o)?;
    if out.exists() && fs::read_dir(out).map_err(|e| e.to_string())?.next().is_some() {
        return Err(format!("{}: finns och är inte tom", out.display()));
    }
    let mut files: Vec<(String, Vec<u8>, u32)> = vec![
        ("systemd/dashpost.service".into(), render(o, "deploy/dashpost.service").into_bytes(), 0o644),
        ("systemd/dashpost-auth.service".into(), render(o, "deploy/dashpost-auth.service").into_bytes(), 0o644),
        ("nginx/dashpost-zone.conf".into(), render(o, "deploy/nginx-dashpost-zone.conf").into_bytes(), 0o644),
        ("nginx/dashpost-location.conf".into(), render(o, "deploy/nginx-dashpost.conf").into_bytes(), 0o644),
        ("INSTALL.md".into(), guide(o).into_bytes(), 0o644),
    ];
    for (p, b) in ASSETS {
        if p.starts_with("web/") || p.starts_with("site/") || p.starts_with("examples/") {
            files.push((p.to_string(), b.to_vec(), 0o644));
        } else if p.starts_with("bin/") {
            files.push((p.to_string(), b.to_vec(), 0o755));
        }
    }
    use std::os::unix::fs::PermissionsExt;
    let mut written = Vec::new();
    for (rel, bytes, mode) in files {
        let path = out.join(&rel);
        if let Some(d) = path.parent() {
            fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
        written.push(rel);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Opts {
        Opts {
            origin: "https://dash.example.org".into(),
            user: "dp".into(),
            root: "/srv/dp/dashboard".into(),
            prefix: "/opt/dp".into(),
        }
    }

    #[test]
    fn rejects_bad_input() {
        for f in [
            |o: &mut Opts| o.origin = "http://x.example".into(),
            |o: &mut Opts| o.origin = "https://x.example/path".into(),
            |o: &mut Opts| o.origin = "https://x.example\nInjected: 1".into(),
            |o: &mut Opts| o.user = "Root;rm".into(),
            |o: &mut Opts| o.root = "/srv/dp".into(),
            |o: &mut Opts| o.root = "/srv/../etc/dashboard".into(),
            |o: &mut Opts| o.root = "/srv/d p/dashboard".into(),
            |o: &mut Opts| o.prefix = "relative".into(),
        ] {
            let mut o = opts();
            f(&mut o);
            assert!(validate(&o).is_err());
        }
        assert!(validate(&opts()).is_ok());
    }

    #[test]
    fn renders_everything() {
        let dir = std::env::temp_dir().join(format!("dashpost-setup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let files = write(&opts(), &dir).unwrap();
        for f in ["systemd/dashpost.service", "web/login.html", "site/_shared/dash.js", "bin/dashpost-push", "examples/hello/index.html", "INSTALL.md"] {
            assert!(files.iter().any(|x| x == f), "{f}");
        }
        let auth = fs::read_to_string(dir.join("systemd/dashpost-auth.service")).unwrap();
        assert!(auth.contains("DASHPOST_AUTH_ORIGINS=https://dash.example.org") && auth.contains("User=dp"));
        assert!(auth.contains("/opt/dp/bin/dashpost-auth") && !auth.contains("example.com"));
        let svc = fs::read_to_string(dir.join("systemd/dashpost.service")).unwrap();
        assert!(svc.contains("DASHPOST_ROOT=/srv/dp/dashboard"));
        let ngx = fs::read_to_string(dir.join("nginx/dashpost-location.conf")).unwrap();
        assert!(ngx.contains("root /srv/dp;"));
        assert!(auth.contains("/var/lib/dp/.config/dashpost-auth/github-secret"));
        assert!(fs::read_to_string(dir.join("INSTALL.md")).unwrap().contains("https://dash.example.org/dashboard/_auth/oauth/google/callback"));
        assert!(write(&opts(), &dir).is_err(), "skriver inte över");
        fs::remove_dir_all(&dir).unwrap();
    }
}
