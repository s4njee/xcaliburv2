//! SEC-5: what storage lets each computer do. The policies are printed for the
//! owner to install, because xxbackup has no business with their accounts.

use crate::job::{Error, Result};
use serde_json::{Value, json};
use xb_store::Place;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Adds snapshots and reads them, and deletes nothing.
    Backup,
    /// Forgets and prunes, on a computer that is trusted.
    Maintenance,
    /// Lists, checks and restores.
    Auditor,
}

/// A policy for AWS IAM, or a line for `authorized_keys`.
pub fn policy(
    role: Role,
    address: &str,
    ssh_key: Option<&str>,
    object_lock: bool,
) -> Result<String> {
    let place =
        xb_store::place(address).map_err(|error| Error::invalid_request(error.to_string()))?;
    match place {
        Place::S3 {
            bucket,
            prefix,
            region,
        } => {
            if ssh_key.is_some() {
                return Err(Error::invalid_request("S3 has no use for an ssh key"));
            }
            let policy = s3(role, &bucket, &prefix, region.as_deref(), object_lock);
            Ok(serde_json::to_string_pretty(&policy).expect("it has only strings"))
        }
        Place::Ssh { path } => {
            if object_lock {
                return Err(Error::invalid_request("Only S3 has Object Lock"));
            }
            let key = ssh_key.ok_or_else(|| {
                Error::invalid_request("Name the public key of the client with --ssh-key")
            })?;
            authorized_key(role, &path, key)
        }
        Place::Other => Err(Error::invalid_request(
            "Roles work with s3:// and ssh:// only. For a server with SFTP, install \
             xxbackup there and use ssh://",
        )),
    }
}

fn s3(role: Role, bucket: &str, prefix: &str, region: Option<&str>, lock: bool) -> Value {
    let partition = match region.and_then(|region| region.split_once('-')) {
        Some(("cn", _)) => "aws-cn",
        Some(("us", rest)) if rest.starts_with("gov-") => "aws-us-gov",
        _ => "aws",
    };
    let bucket = format!("arn:{partition}:s3:::{bucket}");
    let below = match prefix {
        "" => String::new(),
        prefix => format!("{prefix}/"),
    };
    let objects = format!("{bucket}/{below}*");
    let list = |sid: &str, action: Value| {
        let mut statement = json!({
            "Sid": sid,
            "Effect": "Allow",
            "Action": action,
            "Resource": bucket,
        });
        if !below.is_empty() {
            statement["Condition"] = json!({"StringLike": {"s3:prefix": format!("{below}*")}});
        }
        statement
    };
    let allow = |sid: &str, action: Value| {
        json!({
            "Sid": sid,
            "Effect": "Allow",
            "Action": action,
            "Resource": objects,
        })
    };
    let mut statements = vec![
        list("List", json!("s3:ListBucket")),
        allow("Read", json!("s3:GetObject")),
    ];
    if role != Role::Auditor {
        let mut add = vec!["s3:PutObject", "s3:AbortMultipartUpload"];
        if lock {
            add.extend(["s3:PutObjectRetention", "s3:GetObjectRetention"]);
        }
        statements.push(allow("Add", json!(add)));
        // PutObject alone could replace an object, which is as bad as to
        // delete it. The start and the parts of an upload cannot have the
        // header, and make no object.
        statements.push(json!({
            "Sid": "NeverReplace",
            "Effect": "Deny",
            "Action": "s3:PutObject",
            "Resource": objects,
            "Condition": {
                "Null": {"s3:if-none-match": "true"},
                "Bool": {"s3:ObjectCreationOperation": "true"},
            },
        }));
    }
    match role {
        // Someone else's prune would delete what is marked there.
        Role::Backup => statements.push(json!({
            "Sid": "NeverForget",
            "Effect": "Deny",
            "Action": "s3:PutObject",
            "Resource": format!("{bucket}/{below}pending-deletes/*"),
        })),
        Role::Maintenance => {
            // To get parts out of cold storage, which costs money.
            statements.push(allow("Thaw", json!("s3:RestoreObject")));
            let mut delete = vec!["s3:DeleteObject"];
            if lock {
                delete.extend(["s3:DeleteObjectVersion", "s3:GetObjectVersion"]);
            }
            statements.push(allow("Delete", json!(delete)));
        }
        Role::Auditor => {}
    }
    json!({"Version": "2012-10-17", "Statement": statements})
}

fn authorized_key(role: Role, path: &str, key: &str) -> Result<String> {
    let mut lines = key.lines().map(str::trim).filter(|line| !line.is_empty());
    let line = lines.next().unwrap_or_default();
    let kind = line.split_whitespace().next().unwrap_or_default();
    let known = ["ssh-", "ecdsa-", "sk-"]
        .iter()
        .any(|start| kind.starts_with(start));
    // A line that starts with options could undo the ones here.
    if !known || line.split_whitespace().count() < 2 || lines.next().is_some() {
        return Err(Error::invalid_request(
            "This is not one public key of ssh, such as the content of id_ed25519.pub",
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(Error::invalid_request(
            "authorized_keys cannot hold this path",
        ));
    }
    // sshd takes the quotes of the option off, then a shell those of the path.
    let path = path.replace('\'', "'\\''");
    let mode = match role {
        Role::Backup => " --append-only",
        Role::Maintenance => "",
        Role::Auditor => " --read-only",
    };
    let command = format!("xxbackup serve{mode} --restrict-to-path '{path}'");
    Ok(format!(
        "restrict,command=\"{}\" {line}",
        command.replace('"', "\\\"")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3 me@laptop\n";

    fn statements(role: Role, address: &str, lock: bool) -> Vec<Value> {
        let text = policy(role, address, None, lock).unwrap();
        let policy: Value = serde_json::from_str(&text).unwrap();
        policy["Statement"].as_array().unwrap().clone()
    }

    fn actions(statements: &[Value]) -> Vec<String> {
        let allowed = statements.iter().filter(|s| s["Effect"] == "Allow");
        allowed
            .flat_map(|statement| match &statement["Action"] {
                Value::Array(actions) => actions.clone(),
                action => vec![action.clone()],
            })
            .map(|action| action.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn only_maintenance_deletes() {
        for lock in [false, true] {
            for role in [Role::Backup, Role::Maintenance, Role::Auditor] {
                let actions = actions(&statements(role, "s3://bucket/a/b", lock));
                let deletes = actions.iter().any(|action| action.contains("Delete"));
                assert_eq!(deletes, role == Role::Maintenance, "{role:?}: {actions:?}");
                let puts = actions.iter().any(|action| action.contains("Put"));
                assert_eq!(puts, role != Role::Auditor, "{role:?}: {actions:?}");
                assert!(!actions.iter().any(|action| action.contains("Bypass")));
            }
        }
    }

    #[test]
    fn nothing_outside_the_prefix_is_named() {
        for statement in statements(Role::Maintenance, "s3://bucket/a/b", true) {
            let resource = statement["Resource"].as_str().unwrap();
            assert!(
                resource.starts_with("arn:aws:s3:::bucket/a/b/")
                    || statement["Condition"]["StringLike"]["s3:prefix"] == "a/b/*",
                "{statement}"
            );
        }
        let whole = statements(Role::Auditor, "s3://bucket?region=cn-north-1", false);
        assert_eq!(whole[0]["Resource"], "arn:aws-cn:s3:::bucket");
        assert!(whole[0].get("Condition").is_none());
        assert_eq!(whole[1]["Resource"], "arn:aws-cn:s3:::bucket/*");
    }

    #[test]
    fn lines_for_ssh_are_quoted() {
        let line = |role, address: &str, key| policy(role, address, Some(key), false);
        assert_eq!(
            line(Role::Backup, "ssh://nas/~/backup", KEY).unwrap(),
            "restrict,command=\"xxbackup serve --append-only --restrict-to-path 'backup'\" \
             ssh-ed25519 AAAAC3 me@laptop"
        );
        assert!(
            line(Role::Auditor, "ssh://nas/a'b\"c", KEY)
                .unwrap()
                .contains("--read-only --restrict-to-path '/a'\\''b\\\"c'\" ssh-ed25519")
        );
        for bad in [
            "",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "command=\"sh\" ssh-ed25519 AAAA",
            "ssh-ed25519 A\nssh-ed25519 B",
        ] {
            assert!(line(Role::Backup, "ssh://nas/r", bad).is_err(), "{bad}");
        }
        assert!(line(Role::Backup, "ssh://nas/a\nb", KEY).is_err());
        assert!(line(Role::Backup, "sftp://nas/r", KEY).is_err());
        assert!(line(Role::Backup, "/srv/repo", KEY).is_err());
    }
}
