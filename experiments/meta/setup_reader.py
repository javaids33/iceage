"""Create the consumer's MinIO user: GetObject on */metadata/* of the producer's bucket, nothing else.

Usage: MINIO_ADMIN_USER=.. MINIO_ADMIN_SECRET=.. python setup_reader.py ENDPOINT BUCKET OUT_CREDS_JSON
The generated secret is written only to OUT_CREDS_JSON (keep it outside the repository).
"""
import json
import os
import secrets
import sys
import tempfile

from minio.credentials import StaticProvider
from minio.minioadmin import MinioAdmin

endpoint, bucket, out = sys.argv[1], sys.argv[2], sys.argv[3]
admin = MinioAdmin(endpoint.replace("http://", ""), secure=False,
                   credentials=StaticProvider(os.environ["MINIO_ADMIN_USER"], os.environ["MINIO_ADMIN_SECRET"]))
user, secret = "meta-reader", secrets.token_urlsafe(24)
policy = {"Version": "2012-10-17", "Statement": [
    {"Effect": "Allow", "Action": ["s3:GetObject"], "Resource": [f"arn:aws:s3:::{bucket}/*/metadata/*"]}]}
with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
    json.dump(policy, f)
admin.policy_add("metadata-only", f.name)
os.unlink(f.name)
admin.user_add(user, secret)
admin.attach_policy(["metadata-only"], user=user)
json.dump({"access_key": user, "secret_key": secret}, open(out, "w"))
print("reader created with policy metadata-only on", bucket)
