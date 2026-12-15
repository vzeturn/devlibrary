#!/bin/bash
# RT-2195 (ADR 0244): stop the persistent POS WIN oracle machine on EC2 (Windows Server 2022, tagged
# rt=RT-2195 role=pos-oracle). The instance is stopped, never terminated, so its primary ENI keeps the MAC that
# the SMILE licence (SMILE_SVR GlobPara IDSTRING) is bound to. No inbound ports: reach it through SSM only.
# An idle alarm (rt-2195-pos-oracle-idle-stop, CPU below 3% for 30 min) and a 4 h shutdown armed at every boot
# stop it on their own. Needs the AWS CLI with ec2:Describe/Start/StopInstances (and ssm:Describe* for start).
set -euo pipefail
ORACLE_REGION=${AWS_DEFAULT_REGION:-ap-southeast-1}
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
aws ec2 stop-instances --region "$ORACLE_REGION" --instance-ids "$ID" >/dev/null
aws ec2 wait instance-stopped --region "$ORACLE_REGION" --instance-ids "$ID"
read -r _ STATE MAC TYPE <<<"$(oracle_show "$ID")"
echo "instance $ID $STATE ($TYPE) mac $MAC"
