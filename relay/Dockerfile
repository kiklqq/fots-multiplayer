FROM oven/bun:1-alpine

WORKDIR /app
COPY package.json tsconfig.json ./
COPY src ./src

ENV FOTS_HTTP_HOST=0.0.0.0
ENV FOTS_HTTP_PORT=7780
ENV FOTS_UDP_HOST=0.0.0.0
ENV RELAY_UDP_PORT_RANGE=30000-59999
ENV RELAY_PUBLIC_HOST=127.0.0.1

EXPOSE 7780/tcp

CMD ["bun", "run", "src/index.ts"]
