#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnitDetails {
    pub(super) pid: u32,
    pub(super) path: Option<String>,
    pub(super) account: Option<String>,
}

#[derive(Default)]
struct RawUnit<'a> {
    id: Option<&'a str>,
    load_state: Option<&'a str>,
    pid: u32,
    path: Option<String>,
    user: Option<&'a str>,
    dynamic_user: bool,
}

impl RawUnit<'_> {
    fn into_entry(self) -> Option<(String, UnitDetails)> {
        let id = self.id?;
        if self.load_state != Some("loaded") || !id.ends_with(".service") {
            return None;
        }
        let account = match self.user {
            Some(u) if !u.is_empty() => Some(u.to_string()),
            _ if self.dynamic_user => None,
            _ => Some("root".to_string()),
        };
        Some((
            id.to_string(),
            UnitDetails {
                pid: self.pid,
                path: self.path,
                account,
            },
        ))
    }
}

fn parse_exec_path(val: &str) -> Option<String> {
    let path = val
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("path=")?
        .split_once(" ;")?
        .0
        .trim();
    path.starts_with('/').then(|| path.to_string())
}

pub(super) fn parse_show(text: &str) -> std::collections::HashMap<String, UnitDetails> {
    let mut units = std::collections::HashMap::new();
    let mut cur = RawUnit::default();

    for line in text.lines() {
        if line.trim().is_empty() {
            if let Some((k, v)) = std::mem::take(&mut cur).into_entry() {
                units.insert(k, v);
            }
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let val = val.trim();
        match key.trim() {
            "Id" => cur.id = Some(val),
            "LoadState" => cur.load_state = Some(val),
            "MainPID" => cur.pid = val.parse().unwrap_or(0),
            "ExecStart" if cur.path.is_none() => cur.path = parse_exec_path(val),
            "User" => cur.user = Some(val),
            "DynamicUser" => cur.dynamic_user = matches!(val, "yes" | "true" | "1"),
            _ => {}
        }
    }

    if let Some((k, v)) = cur.into_entry() {
        units.insert(k, v);
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arbitrary_order_and_accounts() {
        let input = "\
ExecStart={ path=/usr/sbin/sshd ; argv[]=/usr/sbin/sshd -D $OPTIONS ; ignore_errors=no ; pid=0 }
DynamicUser=no
User=
MainPID=421
LoadState=loaded
Id=sshd.service

Id=nginx.service
LoadState=loaded
MainPID=1001
User=www-data
DynamicUser=no
ExecStart={ path=/usr/sbin/nginx ; argv[]=/usr/sbin/nginx -g daemon off; ; ignore_errors=no }

DynamicUser=yes
LoadState=loaded
Id=dyn-empty.service
User=
MainPID=2002
ExecStart={ path=/usr/local/bin/worker ; argv[]=/usr/local/bin/worker --fast ; ignore_errors=yes }

Id=dyn-named.service
LoadState=loaded
User=ephemeral
DynamicUser=yes
MainPID=0";

        let map = parse_show(input);
        assert_eq!(map.len(), 4);
        assert_eq!(
            map.get("sshd.service"),
            Some(&UnitDetails {
                pid: 421,
                path: Some("/usr/sbin/sshd".to_string()),
                account: Some("root".to_string()),
            })
        );
        assert_eq!(
            map.get("nginx.service"),
            Some(&UnitDetails {
                pid: 1001,
                path: Some("/usr/sbin/nginx".to_string()),
                account: Some("www-data".to_string()),
            })
        );
        assert_eq!(
            map.get("dyn-empty.service"),
            Some(&UnitDetails {
                pid: 2002,
                path: Some("/usr/local/bin/worker".to_string()),
                account: None,
            })
        );
        assert_eq!(
            map.get("dyn-named.service"),
            Some(&UnitDetails {
                pid: 0,
                path: None,
                account: Some("ephemeral".to_string()),
            })
        );
    }

    #[test]
    fn filters_non_loaded_and_non_service() {
        let input = "\
Id=sshd.socket
LoadState=loaded
MainPID=10

Id=missing.service
LoadState=not-found
MainPID=20

Id=masked.service
LoadState=masked
MainPID=0";

        assert!(parse_show(input).is_empty());
    }

    #[test]
    fn handles_exec_path_edge_cases_and_blank_lines() {
        let input = "\n\n\
Id=rel.service
LoadState=loaded
MainPID=5
ExecStart={ path=sbin/app ; argv[]=sbin/app -x ; ignore_errors=no }


Id=multi.service
LoadState=loaded
MainPID=9
ExecStart={ path=relative/bin ; argv[]=relative/bin }
ExecStart={ path=/opt/app/run ; argv[]=/opt/app/run --port=8080 ; ignore_errors=no }
\n";

        let map = parse_show(input);
        assert_eq!(map.len(), 2);
        assert_eq!(map["rel.service"].path, None);
        assert_eq!(map["rel.service"].account.as_deref(), Some("root"));
        assert_eq!(map["multi.service"].path.as_deref(), Some("/opt/app/run"));
        assert!(parse_show("").is_empty());
    }
}
