# the codespace for simplixin-backend repo
build it and publish it to ghcr and then redeploy from render.

1. Log in to GHCR: `echo YOUR_GITHUB_TOKEN | docker login ghcr.io -u YOUR_USERNAME --password-stdin`

2. Build the docker image: `docker build -t ghcr.io/your_username/your_repo_name:latest .`

3. Publish the image: `docker publish ghcr.io/byte-q/simplixin-backend:latest`

4. Deploy to render: `ghcr.io/byte-q/simplixin-backend:latest` and in the credential section add the username and the password which is the token we created in .env GITHUB_ACCESS_TOKEN=
