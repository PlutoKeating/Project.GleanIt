# 从仓库根构建，源码要读根目录的 release-kit.json 与 spec/：
#   NODE_AUTH_TOKEN=<能读 GitHub Packages 的令牌> docker build --secret id=npm,env=NODE_AUTH_TOKEN --file services/gleanit-api/Dockerfile .
FROM node:24-bookworm-slim AS build
WORKDIR /repo/services/gleanit-api
COPY services/gleanit-api/package.json services/gleanit-api/package-lock.json services/gleanit-api/.npmrc ./
RUN --mount=type=secret,id=npm,env=NODE_AUTH_TOKEN npm ci
COPY release-kit.json /repo/
COPY spec/agents.json spec/standing-keys.json /repo/spec/
COPY services/gleanit-api/src ./src
RUN npm run build:node

FROM node:24-bookworm-slim
WORKDIR /app
ENV NODE_ENV=production LISTEN_HOST=0.0.0.0 PORT=8787 GLEANIT_HOME=/data
COPY --from=build /repo/services/gleanit-api/dist ./dist
COPY services/gleanit-api/migrations ./migrations
RUN mkdir /data && chown node:node /data && chmod 700 /data
USER node
VOLUME /data
EXPOSE 8787
STOPSIGNAL SIGTERM
CMD ["node", "dist/node/main.mjs"]
