#!/bin/sh
# Live interop checks against an IceAge on :18100 (see serve_iceage_18100.sh).
# Uses only the `interop` namespace. Starts a second LakeSail container whose catalog is the proxy.
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
NET=iceage-quickstart_default
MSYS_NO_PATHCONV=1 docker run --rm --network $NET --add-host host.docker.internal:host-gateway \
  -v "$HERE:/work" --entrypoint python exectable-demo:latest /work/pyiceberg_proxy.py
docker inspect iceage-interop-sail >/dev/null 2>&1 || docker run -d --name iceage-interop-sail --network $NET \
  --add-host host.docker.internal:host-gateway \
  -e SAIL_MODE=local-cluster -e SAIL_CATALOG__DEFAULT_CATALOG=lake \
  -e 'SAIL_CATALOG__LIST=[{type="iceberg-rest", name="lake", uri="http://host.docker.internal:18100/iceberg"}]' \
  -e AWS_ACCESS_KEY_ID=admin -e AWS_SECRET_ACCESS_KEY=password -e AWS_ALLOW_HTTP=true \
  -e AWS_VIRTUAL_HOSTED_STYLE_REQUEST=false -e AWS_REGION=us-east-1 -e AWS_ENDPOINT=http://minio:9000 \
  iceage-quickstart-sail:latest
sleep 5
for f in spark_proxy.py spark_branch.py; do
  docker cp "$HERE/$f" iceage-interop-sail:/tmp/$f
  MSYS_NO_PATHCONV=1 docker exec iceage-interop-sail python /tmp/$f
done
