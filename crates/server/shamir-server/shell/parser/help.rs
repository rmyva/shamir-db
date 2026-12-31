//! The fixed interactive help (stderr only; never argv-derived). The command
//! lines are checked against the grammar by `tests/help_tests.rs`.

pub(super) const INTERACTIVE_HELP: &str = r#"commands:
  connect [NAME] [--auth scram|key]
  ping
  profile list | profile show NAME
  db list | db create NAME [--if-not-exists] [--yes] | db rename NAME TO [--yes] | db drop NAME [--cascade] [--if-exists] [--yes]
  repo list | repo describe REPO
  repo create NAME [--engine ENGINE] [--durability-file PATH] [--if-not-exists] [--yes] | repo rename NAME TO [--yes] | repo drop NAME [--cascade] [--if-exists] [--yes] | repo alter NAME --file PATH [--yes]
  table list REPO | table describe REPO TABLE | table schema REPO TABLE
  table create REPO TABLE [--file PATH] [--if-not-exists] [--yes] | table rename REPO TABLE TO [--yes] | table drop REPO TABLE [--cascade] [--if-exists] [--yes]
  table buffer REPO TABLE | table buffer-set REPO TABLE --file PATH [--yes] | table buffer-alter REPO TABLE --file PATH [--yes]
  table retention REPO TABLE [--max-age-secs S] [--max-count N] [--min-count N] [--unlimited] [--yes] | table purge REPO TABLE [--older-than-secs S] [--before-ms MS] [--yes]
  index list REPO TABLE
  index create REPO TABLE NAME --field PATH [--unique] [--sorted] [--include PATH] [--kind KIND] [--tokenizer NAME] [--language NAME] [--func NAME] [--dim N] [--metric NAME] [--quantization NAME] [--if-not-exists] [--yes]
  index rename REPO TABLE NAME TO [--yes] | index drop REPO TABLE NAME [--if-exists] [--yes]
  schema set REPO TABLE --file PATH [--yes] | schema add REPO TABLE --file PATH [--yes] | schema remove REPO TABLE PATH [--yes]
  function list [FOLDER]
  function create NAME --file PATH [--lang LANG] [--replace] [--visibility V] [--security MODE] [--secret-grant NAME] [--net-grant HOST] [--optimize MODE] [--yes]
  function check --file PATH [--lang LANG] [--optimize MODE] | function describe NAME | function export NAME [--out PATH] [--source-out PATH]
  function drop NAME [--if-exists] [--yes] | function rename NAME TO [--yes] | function alter NAME --optimize MODE [--yes]
  function folders | function folder-create PATH [--yes] | function folder-rename PATH TO [--yes]
  function call NAME [--repo REPO] [--file PATH] [--yes]
  validator create NAME --file PATH [--lang LANG] [--replace] [--yes] | validator check --file PATH [--lang LANG] [--optimize MODE] | validator drop NAME [--if-exists] [--yes] | validator rename NAME TO [--yes]
  validator bind NAME REPO TABLE --on insert,update,upsert,delete [--priority N] [--yes] | validator unbind NAME REPO TABLE [--yes] | validator list [REPO TABLE]
  status
  version show | version stamp | version migrate
  replication subscriptions | replication publications | replication status | replication hello --node-id ID | replication pull DATABASE REPO FROM [--limit N]
  replication profile-create NAME --file PATH [--yes] | replication profile-drop NAME [--yes] | replication publication-create NAME --scope DB[/REPO[/TABLE]] [--yes] | replication publication-drop NAME [--yes]
  replication subscription-create NAME UPSTREAM PUBLICATION PROFILE [--paused] [--yes] | replication subscription-drop NAME [--confirm-quarantine] [--yes] | replication subscription-pause NAME [--yes] | replication subscription-resume NAME [--yes] | replication subscription-set-profile NAME PROFILE [--yes]
  data count DATABASE REPO TABLE | data head DATABASE REPO TABLE N | data get DATABASE REPO TABLE KEY [SCOPE]
  data query DATABASE [--file PATH] [--page-size N]
  data insert DATABASE [--file PATH] [--yes] | data update DATABASE [--file PATH] [--yes] | data delete DATABASE [--file PATH] [--yes] | data upsert DATABASE [--file PATH] [--yes] | data apply DATABASE [--file PATH] [--yes]
  data watch DATABASE REPO TABLE [--events N] [--seconds S] [--initial] [--incarnations]
  tx begin DATABASE REPO [--isolation LEVEL] | tx commit [--yes] | tx rollback [--yes] (interactive only)
  changes REPO FROM [--limit N] [--incarnations] | wait REPO VERSION [--timeout-ms MS]
  user list | user create NAME [--role ROLE] [--database DB] [--yes] | user drop NAME [--if-exists] [--yes] | user superuser NAME on|off [--yes] | user replicator NAME on|off [--yes]
  role grant ROLE USER [--yes] | role revoke ROLE USER [--yes]
  group tree [--db DB] | group members | group create NAME [--yes] | group drop NAME [--if-exists] [--yes] | group rename NAME TO [--yes] | group add NAME USER [--yes] | group remove NAME USER [--yes]
  rights show PATH
  rest ping --authority HOST:PORT | rest count DATABASE REPO TABLE --authority HOST:PORT
  key list [--user USER] | key enroll [--user USER] [--label LABEL] [--key-file PATH] [--yes] | key revoke KID [--user USER] [--yes]
  password change --active-keys keep_active|revoke_all [--yes]
  chmod PATH MODE [--yes] | chown PATH OWNER [--yes] | chgrp PATH GROUP [--yes]
  activity sessions [--all] [--limit N] | activity requests [--all] [--limit N] | activity cancel REQUEST_ID [--yes]
  activity transactions [--all] [--limit N] | activity cursors [--all] [--limit N] | activity cancel-tx HANDLE [--yes] | activity cancel-cursor CURSOR_ID [--yes]
  log [--file] [--level LEVEL] [--target PREFIX] [--contains TEXT] [--from-ns NS] [--through-ns NS] [--limit N] [--after CONTINUATION] [--follow] [--seconds S]
  audit [--user USER] [--event EVENT] [--result RESULT] [--from-ns NS] [--through-ns NS] [--limit N] [--after CONTINUATION]
  metrics [PREFIX] [--limit N]
  shapes list REPO [--limit N] | shapes reset REPO [--yes] | ddl status REPO TABLE OP_ID
  holds list REPO | holds cancel REPO ID [--yes]
  logout [--others] [--yes] | kick USER [--session HANDLE] [--yes]
  backup start --to DIR [--yes] | backup status | backup cancel [--yes]
  backup verify SNAPSHOT | backup restore | backup snapshot | backup schedule show
  schema-migration status --database-id ID [--file PATH] | schema-migration plan --database-id ID [--file PATH] | schema-migration apply --database-id ID [--file PATH] [--yes]
  export online start DATABASE [--repo R] [--table T] [--schema-only] [--include-artifacts] [--yes]
  export online status (interactive only)
  export online cancel [--yes] (interactive only)
  export logical | import logical
  diag wal | diag durability REPO | diag integrity
  quit | exit
secret source flags: --secret-stdin | --secret-fd N (Unix only) | --secret-env NAME | --secret-prompt
caution: --secret-env NAME accepts only SHAMIR_SHELL_PASSWORD; an environment variable's value can be visible to other processes on the host and to shell history, so prefer --secret-stdin or the no-echo --secret-prompt. Profiles are stored in the profile directory (see `profile list`); the pin is never displayed.
The chmod, chown and chgrp mutations require confirmation (interactive `yes` or --yes) and refuse the root resource; the server authorizes every request.
Every change requires confirmation (interactive `yes` or --yes). A command that destroys data says what is lost before it asks.
data query, insert, update, delete, upsert and apply, and schema-migration with a migration document, read one JSON document from --file PATH, or in batch mode from standard input (after the password line when --secret-stdin is used). The forms are in the operations guide. Repository names are of the profile database, except where the command names a DATABASE.
log, audit and metrics need a superuser. log shows the newest lines in the memory of the server first; --after and --follow show later lines in their order and count those the server no longer had in lines_lost. --file reads the log file instead, from its end. --follow collects for --seconds S (10 without it, 50 at most), or until it has 10000 lines, a request fails or Ctrl+C is pressed: the lines collected so far are shown, and ended says why. A server too busy to reply is asked again; busy_replies counts how often. One audit command makes up to ten requests when its filters pass few records, and the server writes an audit record about each of them.
Activity cancellation is authorized by the server for the request owner (any of that user's sessions); another session is operationally useful but not an authorization requirement.
The backup start and cancel commands require confirmation and the --to path is passed to the server unmodified. backup verify, backup restore, backup snapshot, version migrate, export logical, import logical and diag integrity are explained only: the shell prints the manual command, its OS rights and its destructive effects and runs nothing. backup schedule show is a working command. Key login and key enroll read the private key only from --key-file PATH or the no-echo prompt, never from an argument. Key enroll shows the key fingerprint and requires confirmation before committing. With its own --key-file, --secret-prompt asks for the login password only.
password change requires --active-keys and confirmation. It reads the current and the new password from the no-echo prompt (the new one twice), or in batch mode with --secret-stdin as two further lines after the login password. It ends every session of the account, this one included: connect again with the new password. After a login with the bootstrap token the current password is that token.
user create reads the new password from the no-echo prompt (twice), or in batch mode with --secret-stdin as one further line after the login password.
A profile without a pin is refused; the shell shows the pin the server presents so that it can be verified and added to the profile.
"#;

#[cfg(test)]
#[path = "../tests/help_tests.rs"]
mod help_tests;
