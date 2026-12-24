#!/usr/bin/env bash
set -euo pipefail

# Standalone vendor-native AWS CloudFormation Change Set deployment script.
# Operates directly against checked-in template.yaml and parameters/<env>.json
# with standard AWS CLI v2 — zero dependency on Rippflow Cloud or Rippflow licensing.

ENV_NAME="${1:-dev}"
AWS_REGION_TARGET="${AWS_REGION:-us-east-1}"
STACK_NAME="${STACK_NAME:-conditional-approval-routing-${ENV_NAME}}"
PARAM_FILE="parameters/${ENV_NAME}.json"
CHANGE_SET_NAME="deploy-$(date -u +%Y%m%d%H%M%S)"

if [[ ! -f "$PARAM_FILE" ]]; then
  echo "Missing parameter file: $PARAM_FILE" >&2
  exit 1
fi

CHANGE_TYPE="UPDATE"
if ! aws cloudformation describe-stacks --region "$AWS_REGION_TARGET" --stack-name "$STACK_NAME" >/dev/null 2>&1; then
  CHANGE_TYPE="CREATE"
fi

echo "Creating CloudFormation Change Set ($CHANGE_TYPE) for stack '$STACK_NAME' in '$AWS_REGION_TARGET'..."
aws cloudformation create-change-set \
  --region "$AWS_REGION_TARGET" \
  --stack-name "$STACK_NAME" \
  --change-set-name "$CHANGE_SET_NAME" \
  --change-set-type "$CHANGE_TYPE" \
  --template-body file://template.yaml \
  --parameters "file://${PARAM_FILE}" \
  --capabilities CAPABILITY_IAM

aws cloudformation wait change-set-create-complete \
  --region "$AWS_REGION_TARGET" \
  --stack-name "$STACK_NAME" \
  --change-set-name "$CHANGE_SET_NAME"

aws cloudformation describe-change-set \
  --region "$AWS_REGION_TARGET" \
  --stack-name "$STACK_NAME" \
  --change-set-name "$CHANGE_SET_NAME" \
  --query 'Changes[].ResourceChange.{Action:Action,LogicalId:LogicalResourceId,Type:ResourceType,Replacement:Replacement}' \
  --output table

if [[ "${EXECUTE_CHANGE_SET:-false}" == "true" ]]; then
  aws cloudformation execute-change-set \
    --region "$AWS_REGION_TARGET" \
    --stack-name "$STACK_NAME" \
    --change-set-name "$CHANGE_SET_NAME"
  if [[ "$CHANGE_TYPE" == "CREATE" ]]; then
    aws cloudformation wait stack-create-complete --region "$AWS_REGION_TARGET" --stack-name "$STACK_NAME"
  else
    aws cloudformation wait stack-update-complete --region "$AWS_REGION_TARGET" --stack-name "$STACK_NAME"
  fi
  aws cloudformation describe-stacks \
    --region "$AWS_REGION_TARGET" \
    --stack-name "$STACK_NAME" \
    --query 'Stacks[0].Outputs' \
    --output table
else
  echo "Change Set '$CHANGE_SET_NAME' prepared. Re-run with EXECUTE_CHANGE_SET=true to apply."
fi
