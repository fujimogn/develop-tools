#!/bin/sh
: > "$OP_SERVICE_ACCOUNT_TOKEN/op-called"
[ "$1" = read ] && [ "$2" = 'op://test-vault/test-item/api-key' ] || exit 7
printf 'test-api-key'
