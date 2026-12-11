# Deploying to AWS with k3s on EC2

This guide takes the repository from a local build to a running k3s cluster on
AWS EC2. We use the **existing manifests in `deploy/`** unchanged except for
image and hostname values.

Target layout:

```
Route 53 → Elastic IP (control node) → k3s Traefik ingress
                                      ├─ api, rag, gateway, worker-dm, worker-post
                                      └─ observability: Jaeger, Prometheus, Grafana
ECR (image) ──pull──> EC2 nodes
RDS Postgres / Upstash Redis / R2 ──network──> pods
```

For a pilot, **one EC2 instance** is enough (control + worker roles combined).
Steps below use one node; section 10 explains adding workers.

---

## Step 1 — Prerequisites (on your laptop)

```bash
aws configure                       # region + access key; use eu-central-1 or us-east-1
aws sts get-caller-identity         # confirm account id
kubectl version --client            # already installed
docker version
```

You need a domain you control (e.g. `simplixin.example.com`) and an SSH key pair
in the target region.

Store the values you will reuse everywhere:

```bash
export REGION=eu-central-1
export ACCOUNT_ID=$(aws sts get-caller-identity --query Account --output text)
export ECR=$ACCOUNT_ID.dkr.ecr.$REGION.amazonaws.com/simplixin
```

---

## Step 2 — Network and security group

Use the default VPC for the pilot. Create a security group that allows your SSH
and the k3s API from your IP, HTTP/HTTPS from the internet, and full traffic
between cluster nodes:

```bash
VPC_ID=$(aws ec2 describe-vpcs --filters Name=isDefault,Values=true \
  --query 'Vpcs[0].VpcId' --output text)
MY_IP=$(curl -s https://checkip.amazonaws.com)/32

SG_ID=$(aws ec2 create-security-group \
  --group-name simplixin-k3s --description "k3s pilot" --vpc-id $VPC_ID \
  --query GroupId --output text)

aws ec2 authorize-security-group-ingress --group-id $SG_ID --protocol tcp --port 22   --cidr $MY_IP
aws ec2 authorize-security-group-ingress --group-id $SG_ID --protocol tcp --port 6443 --cidr $MY_IP
aws ec2 authorize-security-group-ingress --group-id $SG_ID --protocol tcp --port 80   --cidr 0.0.0.0/0
aws ec2 authorize-security-group-ingress --group-id $SG_ID --protocol tcp --port 443  --cidr 0.0.0.0/0
aws ec2 authorize-security-group-ingress --group-id $SG_ID --protocol all --source-group $SG_ID
```

The `--source-group` rule is what lets pods on different nodes talk to each other.

---

## Step 3 — IAM role so nodes can pull from ECR

```bash
aws iam create-role --role-name simplixin-ec2 \
  --assume-role-policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"ec2.amazonaws.com"},"Action":"sts:AssumeRole"}]}'
aws iam attach-role-policy --role-name simplixin-ec2 \
  --policy-arn arn:aws:iam::aws:policy/AmazonEC2ContainerRegistryReadOnly
aws iam attach-role-policy --role-name simplixin-ec2 \
  --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore
aws iam create-instance-profile --instance-profile-name simplixin-ec2
aws iam add-role-to-instance-profile --instance-profile-name simplixin-ec2 --role-name simplixin-ec2
```

`AmazonSSMManagedInstanceCore` is optional but very useful: you get shell access
through Systems Manager without exposing SSH.

---

## Step 4 — Launch the EC2 instance

Pick an Ubuntu 24.04 LTS AMI:

```bash
AMI=$(aws ec2 describe-images --owners 099720109477 \
  --filters 'Name=name,Values=ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*' \
  --query 'sort_by(Images, &CreationDate)[-1].ImageId' --output text)

aws ec2 run-instances \
  --image-id $AMI --instance-type t3.large \
  --key-name <your-keypair> --security-group-ids $SG_ID \
  --iam-instance-profile Name=simplixin-ec2 \
  --block-device-mappings '[{"DeviceName":"/dev/sda1","Ebs":{"VolumeSize":40,"VolumeType":"gp3"}}]' \
  --tag-specifications 'ResourceType=instance,Tags=[{Key=Name,Value=simplixin-k3s}]' \
  --query 'Instances[0].InstanceId' --output text
```

Allocate an Elastic IP so DNS stays stable across reboots:

```bash
INSTANCE_ID=<instance-id-from-above>
EIP_ALLOC=$(aws ec2 allocate-address --domain v4 --query AllocationId --output text)
aws ec2 associate-address --instance-id $INSTANCE_ID --allocation-id $EIP_ALLOC
EIP=$(aws ec2 describe-addresses --allocation-ids $EIP_ALLOC --query 'Addresses[0].PublicIp' --output text)
echo $EIP
```

---

## Step 5 — Install k3s

```bash
ssh -i ~/.ssh/<key>.pem ubuntu@$EIP <<'EOF'
curl -sfL https://get.k3s.io | sh -s - --write-kubeconfig-mode 644
sudo systemctl status k3s --no-pager | head -20
EOF
```

k3s ships with Traefik as the default ingress controller, which matches the
`ingressClassName: traefik` in `deploy/ingress.yaml`.

Copy the kubeconfig to your laptop and point it at the Elastic IP:

```bash
mkdir -p ~/.kube
scp -i ~/.ssh/<key>.pem ubuntu@$EIP:/etc/rancher/k3s/k3s.yaml ~/.kube/simplixin-config
sed "s/127.0.0.1/$EIP/" ~/.kube/simplixin-config > ~/.kube/config
chmod 600 ~/.kube/config
kubectl get nodes
```

---

## Step 6 — Build and push the image to ECR

```bash
aws ecr create-repository --repository-name simplixin --region $REGION

docker build -t simplixin:latest .
aws ecr get-login-password --region $REGION | \
  docker login --username AWS --password-stdin $ACCOUNT_ID.dkr.ecr.$REGION.amazonaws.com

docker tag simplixin:latest $ECR:latest
docker push $ECR:latest
```

The Dockerfile produces one image with all five binaries; no per-service build
is needed.

---

## Step 7 — Create the secrets

```bash
cp deploy/secret.template.yaml deploy/secret.yaml
cp deploy/observability/secret.template.yaml deploy/observability/secret.yaml
```

Fill in `deploy/secret.yaml` with real values: `DATABASE_URL` (direct),
`DATABASE_URL_POOLED`, `JWT_SECRET`, `REDIS_URL`, `GOOGLE_API_KEY`,
`ZERNIO_API_KEY`, `MAILEROO_API_KEY`, `INTERNAL_SERVICE_TOKEN`. Set Grafana's
admin password in `deploy/observability/secret.yaml`.

These files are gitignored — never commit them.

---

## Step 8 — Point manifests at your registry and domain

```bash
cd deploy
sed -i "s#registry.example.com/simplixin:latest#$ECR:latest#" api.yaml rag.yaml \
  worker-dm.yaml worker-post.yaml gateway.yaml
DOMAIN=simplixin.example.com
sed -i "s/api.simplixin.example.com/api.$DOMAIN/g; s/gateway.simplixin.example.com/gateway.$DOMAIN/g" ingress.yaml
sed -i "s#https://api.simplixin.example.com#https://api.$DOMAIN#; s#https://app.simplixin.example.com#https://app.$DOMAIN#" configmap.yaml
cd ..
```

Also set the OTLP endpoint to the in-cluster Jaeger service — this is already
the default in `deploy/configmap.yaml`:

```
OTEL_EXPORTER_OTLP_ENDPOINT: http://jaeger-collector.observability.svc:4317
```

---

## Step 9 — Apply

```bash
kubectl apply -k deploy
kubectl -n simplixin get pods -w
kubectl -n observability get pods -w
```

Wait until every pod is `Running`. The API pod runs migrations on startup; if
the database is unreachable it will `CrashLoopBackOff` — check with
`kubectl -n simplixin logs deploy/api`.

---

## Step 10 — DNS and TLS

Create an A record for `api` and `gateway` pointing at `$EIP` in Route 53.

For free TLS, install cert-manager:

```bash
kubectl apply -f https://github.com/cert-manager/cert-manager/releases/download/v1.18.2/cert-manager.yaml
```

Create `deploy/letsencrypt.yaml`:

```yaml
apiVersion: cert-manager.io/v1
kind: ClusterIssuer
metadata:
  name: letsencrypt
spec:
  acme:
    email: you@example.com
    server: https://acme-v02.api.letsencrypt.org/directory
    privateKeySecretRef: { name: letsencrypt }
    solvers:
      - http01:
          ingress:
            ingressClassName: traefik
```

Then add these annotations to `deploy/ingress.yaml`:

```yaml
metadata:
  annotations:
    cert-manager.io/cluster-issuer: letsencrypt
spec:
  tls:
    - hosts: [api.simplixin.example.com, gateway.simplixin.example.com]
      secretName: simplixin-tls
```

`kubectl apply -k deploy` again and wait for `kubectl get certificate`.

---

## Step 11 — Verify

```bash
kubectl -n simplixin get pods
curl https://api.simplixin.example.com/health
curl https://api.simplixin.example.com/metrics | head

# Internal dashboards (port-forward, do not expose publicly)
kubectl -n observability port-forward svc/grafana 3000:3000
kubectl -n observability port-forward svc/jaeger-ui 16686:16686
kubectl -n observability port-forward svc/prometheus 9090:9090
```

Grafana login is `admin` / the password from `deploy/observability/secret.yaml`.
The "Simplixin Overview" dashboard is provisioned automatically.

---

## Step 12 — Add workers (optional)

For more capacity, launch another EC2 instance with the same SG/profile, then:

```bash
TOKEN=$(ssh ubuntu@$EIP 'sudo cat /var/lib/rancher/k3s/server/node-token')
ssh ubuntu@<worker-public-ip> <<EOF
curl -sfL https://get.k3s.io | K3S_URL=https://<control-private-ip>:6443 K3S_TOKEN=$TOKEN sh -
EOF
kubectl get nodes
```

Scale the API/worker Deployments independently:

```bash
kubectl -n simplixin scale deploy/api --replicas=3
kubectl -n simplixin scale deploy/worker-dm --replicas=2
```

---

## Step 13 — Day-2 operations

```bash
# Roll out a new image
docker build -t simplixin:latest . && docker tag simplixin:latest $ECR:latest && docker push $ECR:latest
kubectl -n simplixin rollout restart deploy/api deploy/rag deploy/worker-dm deploy/worker-post deploy/gateway

# Logs
kubectl -n simplixin logs -f deploy/api
kubectl -n simplixin logs -f deploy/worker-dm

# Backups (single-node k3s stores state in SQLite)
ssh ubuntu@$EIP 'sudo k3s etcd-snapshot save'        # works for embedded etcd installs
ssh ubuntu@$EIP 'sudo cp /var/lib/rancher/k3s/server/db/state.db ~/state.db'  # SQLite installs
```

For production, prefer an external database (RDS for app data, ElastiCache or
Upstash for Redis) and keep only stateless pods in k3s.

---

## Troubleshooting

| Symptom | Check |
| --- | --- |
| `ImagePullBackOff` | ECR role attached? `aws ecr get-login-password` works from the node? |
| API `CrashLoopBackOff` | `kubectl -n simplixin logs deploy/api` — usually `DATABASE_URL` or migrations |
| No traces in Jaeger | `OTEL_EXPORTER_OTLP_ENDPOINT` in ConfigMap; Jaeger pod healthy; port 4317 reachable |
| 404 from ingress | `ingressClassName: traefik` present; DNS points at `$EIP`; SG allows 80/443 |
| Pods pending | Insufficient CPU/memory — check `kubectl describe pod` and instance size |

---

## Cost note (pilot)

One `t3.large` (~$60/mo), 40 GB gp3 (~$4/mo), ECR storage (<$1/mo), Elastic IP
(free while attached). RDS/Upstash/R2 are billed separately. Stop the instance
when not in use to cut compute cost:

```bash
aws ec2 stop-instances --instance-ids $INSTANCE_ID
```
