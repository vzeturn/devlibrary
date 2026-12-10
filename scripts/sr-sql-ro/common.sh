# shellcheck shell=bash
# Shared by provision.sh and measure.sh (RT-2698): run a script on the AWS demo SQL host through SSM.
REGION="${AWS_REGION:-ap-southeast-1}"

demo_instance() {
  if [ -n "${INSTANCE_ID:-}" ]; then echo "$INSTANCE_ID"; return; fi
  aws ec2 describe-instances --region "$REGION" \
    --filters Name=tag:Name,Values=azolo-demo-sql Name=instance-state-name,Values=running \
    --query 'Reservations[].Instances[].InstanceId' --output text
}

# ssm_run <instance> <local script file>: prints the remote output, fails when the command fails.
# The script text is logged in SSM history, so it must never contain a secret.
ssm_run() {
  local id="$1" file="$2" cid status
  cid=$(aws ssm send-command --region "$REGION" --instance-ids "$id" --document-name AWS-RunShellScript \
    --timeout-seconds 600 --parameters "commands=[\"f=\$(mktemp); echo $(base64 < "$file" | tr -d '\n') | base64 -d >\$f; bash \$f 2>&1; rc=\$?; rm -f \$f; exit \$rc\"]" \
    --query Command.CommandId --output text)
  while :; do
    sleep 5
    status=$(aws ssm get-command-invocation --region "$REGION" --command-id "$cid" --instance-id "$id" \
      --query Status --output text)
    case "$status" in Pending|InProgress|Delayed) ;; *) break ;; esac
  done
  aws ssm get-command-invocation --region "$REGION" --command-id "$cid" --instance-id "$id" \
    --query StandardOutputContent --output text
  [ "$status" = Success ] || { echo "ssm command $cid ended: $status" >&2; return 1; }
}
