#!/bin/bash
# RT-2195 (ADR 0244): start the persistent POS WIN oracle machine on EC2 (Windows Server 2022, tagged
# rt=RT-2195 role=pos-oracle). The instance is stopped, never terminated, so its primary ENI keeps the MAC that
# the SMILE licence (SMILE_SVR GlobPara IDSTRING) is bound to. No inbound ports: reach it through SSM only.
# An idle alarm (rt-2195-pos-oracle-idle-stop, CPU below 3% for 30 min) and a 4 h shutdown armed at every boot
# stop it on their own. Needs the AWS CLI with ec2:Describe/Start/StopInstances (and ssm:Describe* for start).
set -euo pipefail
ORACLE_REGION=${AWS_DEFAULT_REGION:-ap-southeast-1}
# MAC of the primary ENI recorded at creation (RT-2195 task 4b); the SMILE licence is bound to it.
ORACLE_MAC=${ORACLE_WIN_MAC:-06:ff:c5:23:48:3b}
oracle_id() {
  aws ec2 describe-instances --region "$ORACLE_REGION" \
    --filters Name=tag:rt,Values=RT-2195 Name=tag:role,Values=pos-oracle \
      Name=instance-state-name,Values=pending,running,stopping,stopped \
    --query 'Reservations[].Instances[].InstanceId' --output text
}
oracle_show() {
  aws ec2 describe-instances --region "$ORACLE_REGION" --instance-ids "$1" \
    --query 'Reservations[0].Instances[0].[InstanceId,State.Name,NetworkInterfaces[0].MacAddress,InstanceType]' --output text
}
oracle_one() {
  local ids
  read -r -a ids <<<"$(oracle_id)"
  if [ "${#ids[@]}" -ne 1 ]; then
    echo "expected exactly one instance tagged rt=RT-2195 role=pos-oracle, found ${#ids[@]}: ${ids[*]}" >&2
    exit 2
  fi
  echo "${ids[0]}"
}

ID=$(oracle_one)
aws ec2 start-instances --region "$ORACLE_REGION" --instance-ids "$ID" >/dev/null
aws ec2 wait instance-running --region "$ORACLE_REGION" --instance-ids "$ID"
read -r _ STATE MAC TYPE <<<"$(oracle_show "$ID")"
echo "instance $ID $STATE ($TYPE) mac $MAC"
if [ "$MAC" != "$ORACLE_MAC" ]; then
  echo "MAC changed: expected $ORACLE_MAC, got $MAC; the SMILE licence will not verify on this machine" >&2
  exit 3
fi
for _ in $(seq 1 60); do
  # get-connection-status is live; describe-instance-information can still say Online from before the stop.
  CONN=$(aws ssm get-connection-status --region "$ORACLE_REGION" --target "$ID" --query Status --output text)
  if [ "$CONN" = "connected" ]; then echo "SSM connected"; exit 0; fi
  sleep 10
done
echo "running, but SSM not online after 10 min" >&2
exit 4
