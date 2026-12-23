#!/usr/bin/env bash
# Starts a throwaway Stalwart server in Docker for Kastell's integration tests.
#
# Usage: scripts/stalwart-test-server.sh [start|stop]
#
# After "start", export the printed variables and run:
#   cargo test -p kastell-core --test stalwart
set -euo pipefail

NAME=kastell-stalwart
IMAGE=${STALWART_IMAGE:-stalwartlabs/stalwart:v1}
ADMIN_PW=kastell-bootstrap-pw
USER_NAME=martin
USER_PW=kastell-test-pw
PEER_NAME=bea
# Stores its mail encrypted in the encryption-at-rest tests, so that the
# others can keep reading theirs.
VAULT_NAME=cleo
# Turns on two-factor sign-in in the account security tests, which locks
# its password out of IMAP and Basic sign-in meanwhile.
GUARD_NAME=dora
DOMAIN=kastell.test

if [[ "${1:-start}" == "stop" ]]; then
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  exit 0
fi

docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run -d --name "$NAME" -e STALWART_RECOVERY_ADMIN="admin:$ADMIN_PW" \
  -p 8080:8080 -p 443:443 -p 993:993 -p 465:465 -p 4190:4190 "$IMAGE" >/dev/null

wait_for() {
  for _ in $(seq 1 60); do
    if curl -skf -o /dev/null "$1"; then return 0; fi
    sleep 1
  done
  echo "Stalwart did not answer at $1" >&2
  docker logs "$NAME" >&2
  exit 1
}

jmap() { # jmap <user:password> <json>
  curl -sSfL -u "$1" -H 'Content-Type: application/json' http://localhost:8080/jmap/ -d "$2"
}

wait_for http://localhost:8080/jmap/session

# Finish the setup wizard headlessly. The hostname must be "localhost",
# because Stalwart puts it into the URLs of the JMAP session.
bootstrap=$(jmap "admin:$ADMIN_PW" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
  "methodCalls":[["x:Bootstrap/set",{"update":{"singleton":{"defaultHostname":"localhost",
  "defaultDomain":"'"$DOMAIN"'","requestTlsCertificate":false,"generateDkimKeys":false}}},"c1"]]}')
admin=$(python3 -c 'import json,sys; u=json.load(sys.stdin)["methodResponses"][0][1]["updated"]["singleton"]; print(u["username"]+":"+u["secret"])' <<<"$bootstrap")

docker restart "$NAME" >/dev/null
wait_for https://localhost/jmap/session

domain_id=$(jmap "$admin" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
  "methodCalls":[["x:Domain/query",{},"a"]]}' |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["methodResponses"][0][1]["ids"][0])')

# The second user organizes meetings in the invitation tests. The quotas
# (bytes) give the storage display something to show.
for user in "$USER_NAME:1073741824" "$PEER_NAME:0" "$VAULT_NAME:52428800" "$GUARD_NAME:0"; do
  name=${user%%:*} quota=${user#*:}
  jmap "$admin" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
    "methodCalls":[["x:Account/set",{"create":{"u":{"@type":"User","name":"'"$name"'",
    "domainId":"'"$domain_id"'","quotas":{"maxDiskQuota":'"$quota"'},
    "credentials":{"0":{"@type":"Password","secret":"'"$USER_PW"'"}}}}},"c1"]]}' |
    python3 -c 'import json,sys
args = json.load(sys.stdin)["methodResponses"][0][1]
if not args.get("created"):
    sys.exit(f"Stalwart refused a test user: {args}")'
done

# Let users find each other by address, so calendars can be shared from
# Kastell. Stalwart forbids this by default and applies it after a restart.
jmap "$admin" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
  "methodCalls":[["x:Sharing/set",{"update":{"singleton":{"allowDirectoryQueries":true}}},"c1"]]}' >/dev/null

# The tests run in parallel against two accounts. Stalwart's defaults (1000
# requests a minute and 4 at once per account) are for real users and made
# CI fail with "rate limited", so lift them on this throwaway server.
jmap "$admin" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
  "methodCalls":[
    ["x:Http/set",{"update":{"singleton":{"rateLimitAuthenticated":{"count":100000,"period":60000},
      "rateLimitAnonymous":{"count":100000,"period":60000}}}},"h"],
    ["x:Jmap/set",{"update":{"singleton":{"maxConcurrentRequests":64,"maxConcurrentUploads":64}}},"j"],
    ["x:Security/set",{"update":{"singleton":{"authBanRate":{"count":100000,"period":86400000},
      "abuseBanRate":{"count":100000,"period":86400000}}}},"s"]]}' |
  python3 -c 'import json,sys
for name, args, _ in json.load(sys.stdin)["methodResponses"]:
    if name == "error" or args.get("notUpdated"):
        sys.exit(f"Stalwart refused a test setting: {name} {args}")'

# The same for SMTP: 5 connections a second for each address, and 25
# messages an hour from one sender to one recipient.
throttles=$(jmap "$admin" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
  "methodCalls":[["x:MtaInboundThrottle/get",{"ids":null},"t"]]}' |
  python3 -c 'import json,sys
limits = json.load(sys.stdin)["methodResponses"][0][1]["list"]
print(json.dumps({limit["id"]: {"enable": False} for limit in limits}))')
jmap "$admin" '{"using":["urn:ietf:params:jmap:core","urn:stalwart:jmap"],
  "methodCalls":[["x:MtaInboundThrottle/set",{"update":'"$throttles"'},"t"]]}' |
  python3 -c 'import json,sys
name, args, _ = json.load(sys.stdin)["methodResponses"][0]
if name == "error" or args.get("notUpdated"):
    sys.exit(f"Stalwart refused a test setting: {name} {args}")'
docker restart "$NAME" >/dev/null
wait_for https://localhost/jmap/session

cat <<VARS
KASTELL_TEST_JMAP_URL=https://localhost/.well-known/jmap
KASTELL_TEST_EMAIL=$USER_NAME@$DOMAIN
KASTELL_TEST_PASSWORD=$USER_PW
KASTELL_TEST_PEER_EMAIL=$PEER_NAME@$DOMAIN
KASTELL_TEST_VAULT_EMAIL=$VAULT_NAME@$DOMAIN
KASTELL_TEST_GUARD_EMAIL=$GUARD_NAME@$DOMAIN
KASTELL_TEST_IMAP=localhost:993
KASTELL_TEST_SMTP=localhost:465
KASTELL_TEST_SIEVE=localhost:4190
VARS
