/**
 * Complete OpenAPI 3.1.0 specification served at `GET /v1/openapi.json`.
 */
export function buildOpenApiSpec(serverVersion: string): Record<string, unknown> {
  return {
    openapi: "3.1.0",
    info: {
      title: "FotS Multiplayer Discovery & UDP Relay Control Plane",
      version: serverVersion,
      description:
        "Zero-game-logic HTTP/JSON discovery control plane paired with a 12-byte big-endian opaque UDP relay data plane for Flight of the Swallow Multiplayer.",
    },
    paths: {
      "/v1/health": {
        get: {
          summary: "Check relay reachability, advertised UDP endpoint, and room count",
          responses: {
            "200": {
              description: "Relay server healthy",
              content: {
                "application/json": {
                  schema: { $ref: "#/components/schemas/HealthResponse" },
                },
              },
            },
          },
        },
      },
      "/v1/openapi.json": {
        get: {
          summary: "Fetch this OpenAPI 3.1 specification",
          responses: {
            "200": {
              description: "OpenAPI 3.1 JSON document",
              content: { "application/json": { schema: { type: "object" } } },
            },
          },
        },
      },
      "/v1/rooms": {
        get: {
          summary: "Browse active public rooms",
          parameters: [
            { name: "protocol", in: "query", schema: { type: "integer" } },
            { name: "q", in: "query", schema: { type: "string", maxLength: 64 } },
            { name: "hide_full", in: "query", schema: { type: "boolean", default: false } },
            { name: "hide_locked", in: "query", schema: { type: "boolean", default: false } },
          ],
          responses: {
            "200": {
              description: "Active room list",
              content: {
                "application/json": {
                  schema: { $ref: "#/components/schemas/RoomListResponse" },
                },
              },
            },
          },
        },
        post: {
          summary: "Create a new room as Host (peer_id = 1, host_epoch = 1)",
          requestBody: {
            required: true,
            content: {
              "application/json": {
                schema: { $ref: "#/components/schemas/CreateRoomRequest" },
              },
            },
          },
          responses: {
            "201": {
              description: "Room created",
              content: {
                "application/json": {
                  schema: { $ref: "#/components/schemas/RoomSessionCredentials" },
                },
              },
            },
            "400": { description: "Invalid request payload" },
            "403": { description: "Unsupported protocol version" },
            "429": { description: "Rate limit exceeded" },
          },
        },
      },
      "/v1/rooms/{roomId}/join": {
        post: {
          summary: "Join an existing room by numeric room_id or 6-char room_code",
          parameters: [
            { name: "roomId", in: "path", required: true, schema: { type: "string" } },
          ],
          requestBody: {
            required: true,
            content: {
              "application/json": {
                schema: { $ref: "#/components/schemas/JoinRoomRequest" },
              },
            },
          },
          responses: {
            "200": {
              description: "Joined room",
              content: {
                "application/json": {
                  schema: { $ref: "#/components/schemas/RoomSessionCredentials" },
                },
              },
            },
            "403": { description: "Invalid password or protocol mismatch" },
            "404": { description: "Room not found" },
            "409": { description: "Room is full" },
          },
        },
      },
      "/v1/rooms/{roomId}/heartbeat": {
        post: {
          summary: "Update peer liveness, loading status, and roster; receive latest host/epoch",
          parameters: [
            { name: "roomId", in: "path", required: true, schema: { type: "string" } },
          ],
          requestBody: {
            required: true,
            content: {
              "application/json": {
                schema: { $ref: "#/components/schemas/HeartbeatRequest" },
              },
            },
          },
          responses: {
            "200": {
              description: "Heartbeat acknowledged",
              content: {
                "application/json": {
                  schema: { $ref: "#/components/schemas/HeartbeatResponse" },
                },
              },
            },
            "403": { description: "Invalid relay token" },
            "404": { description: "Room or peer not found" },
          },
        },
      },
      "/v1/rooms/{roomId}/host-ready": {
        post: {
          summary: "Newly elected Host confirms RenetServer is active for host_epoch",
          parameters: [
            { name: "roomId", in: "path", required: true, schema: { type: "string" } },
          ],
          requestBody: {
            required: true,
            content: {
              "application/json": {
                schema: { $ref: "#/components/schemas/HostReadyRequest" },
              },
            },
          },
          responses: {
            "200": {
              description: "Host ready processed",
              content: {
                "application/json": {
                  schema: { $ref: "#/components/schemas/HeartbeatResponse" },
                },
              },
            },
          },
        },
      },
      "/v1/rooms/{roomId}/leave": {
        post: {
          summary: "Gracefully leave room (triggers immediate Host Migration if Host leaves)",
          parameters: [
            { name: "roomId", in: "path", required: true, schema: { type: "string" } },
          ],
          requestBody: {
            required: true,
            content: {
              "application/json": {
                schema: { $ref: "#/components/schemas/LeaveRoomRequest" },
              },
            },
          },
          responses: {
            "200": {
              description: "Left room",
              content: {
                "application/json": {
                  schema: {
                    type: "object",
                    required: ["ok"],
                    properties: { ok: { type: "boolean" } },
                  },
                },
              },
            },
          },
        },
      },
    },
    components: {
      schemas: {
        HealthResponse: {
          type: "object",
          required: [
            "ok",
            "status",
            "server_version",
            "min_protocol_version",
            "max_protocol_version",
            "relay_udp_host",
            "relay_udp_port",
            "uptime_s",
            "rooms_count",
            "active_rooms",
          ],
          properties: {
            ok: { type: "boolean" },
            status: { type: "string", enum: ["ok"] },
            server_version: { type: "string" },
            min_protocol_version: { type: "integer" },
            max_protocol_version: { type: "integer" },
            relay_udp_host: { type: "string" },
            relay_udp_port: { type: "integer", minimum: 1, maximum: 65535 },
            uptime_s: { type: "integer", minimum: 0 },
            rooms_count: { type: "integer", minimum: 0 },
            active_rooms: { type: "integer", minimum: 0 },
          },
        },
        PeerIdentity: {
          type: "object",
          required: ["name", "preset", "player_uid"],
          properties: {
            name: { type: "string", minLength: 1, maxLength: 32 },
            preset: { type: "string", maxLength: 32 },
            player_uid: { type: "string", minLength: 4, maxLength: 64 },
          },
        },
        RoomPlayerSummary: {
          type: "object",
          required: ["peer_id", "name", "preset", "is_host"],
          properties: {
            peer_id: { type: "integer", minimum: 1, maximum: 65534 },
            name: { type: "string", maxLength: 32 },
            preset: { type: "string", maxLength: 32 },
            is_host: { type: "boolean" },
          },
        },
        RoomSummary: {
          type: "object",
          required: [
            "room_id",
            "room_code",
            "name",
            "host_name",
            "status",
            "has_password",
            "protocol_version",
            "player_count",
            "max_players",
            "players",
            "host_peer_id",
            "host_epoch",
            "scene_handle",
            "relay_udp_host",
            "relay_udp_port",
          ],
          properties: {
            room_id: { type: "integer", minimum: 1, maximum: 65535 },
            room_code: { type: "string", pattern: "^[A-Z0-9]{6}$" },
            name: { type: "string", minLength: 1, maxLength: 48 },
            host_name: { type: "string", maxLength: 32 },
            status: { type: "string", enum: ["open", "full", "loading"] },
            has_password: { type: "boolean" },
            protocol_version: { type: "integer" },
            player_count: { type: "integer" },
            max_players: { type: "integer", minimum: 2, maximum: 8 },
            players: { type: "array", items: { $ref: "#/components/schemas/RoomPlayerSummary" } },
            host_peer_id: { type: "integer", minimum: 1, maximum: 65534 },
            host_epoch: { type: "integer", minimum: 1, maximum: 65535 },
            scene_handle: { type: "integer" },
            relay_udp_host: { type: "string" },
            relay_udp_port: { type: "integer", minimum: 1, maximum: 65535 },
          },
        },
        RoomListResponse: {
          type: "object",
          required: ["rooms", "server_time_ms"],
          properties: {
            rooms: { type: "array", items: { $ref: "#/components/schemas/RoomSummary" } },
            server_time_ms: { type: "integer" },
          },
        },
        CreateRoomRequest: {
          type: "object",
          required: ["name", "max_players", "protocol_version"],
          properties: {
            name: { type: "string", minLength: 1, maxLength: 48 },
            password: { type: ["string", "null"], maxLength: 64 },
            max_players: { type: "integer", minimum: 2, maximum: 8 },
            protocol_version: { type: "integer" },
            host: { $ref: "#/components/schemas/PeerIdentity" },
            scene_handle: { type: "integer" },
          },
        },
        JoinRoomRequest: {
          type: "object",
          required: ["protocol_version"],
          properties: {
            password: { type: ["string", "null"], maxLength: 64 },
            protocol_version: { type: "integer" },
            peer: { $ref: "#/components/schemas/PeerIdentity" },
          },
        },
        RoomSessionCredentials: {
          type: "object",
          required: [
            "room_id",
            "room_code",
            "peer_id",
            "assigned_peer_id",
            "host_peer_id",
            "host_epoch",
            "relay_token",
            "session_token_hex",
            "netcode_key_hex",
            "players",
            "relay_udp_host",
            "relay_udp_port",
          ],
          properties: {
            room_id: { type: "integer", minimum: 1, maximum: 65535 },
            room_code: { type: "string" },
            peer_id: { type: "integer", minimum: 1, maximum: 65534 },
            assigned_peer_id: { type: "integer", minimum: 1, maximum: 65534 },
            host_peer_id: { type: "integer", minimum: 1, maximum: 65534 },
            host_epoch: { type: "integer", minimum: 1, maximum: 65535 },
            relay_token: { type: "string", description: "32 hex chars (16-byte UDP auth token)" },
            session_token_hex: { type: "string" },
            netcode_key_hex: { type: "string", description: "64 hex chars (32-byte per-epoch key)" },
            players: { type: "array", items: { $ref: "#/components/schemas/RoomPlayerSummary" } },
            relay_udp_host: { type: "string" },
            relay_udp_port: { type: "integer", minimum: 1, maximum: 65535 },
          },
        },
        HeartbeatRequest: {
          type: "object",
          required: ["peer_id", "host_epoch"],
          properties: {
            peer_id: { type: "integer" },
            relay_token: { type: "string" },
            host_epoch: { type: "integer" },
            loading_scenes: { type: "boolean" },
            is_playing: { type: "boolean" },
            scene_handle: { type: "integer" },
            rtt_ms: { type: "number" },
            name: { type: "string", maxLength: 32 },
            preset: { type: "string", maxLength: 32 },
          },
        },
        HeartbeatResponse: {
          type: "object",
          required: [
            "ok",
            "state",
            "host_peer_id",
            "host_epoch",
            "host_ready",
            "role_revoked",
            "active_peer_ids",
            "players",
          ],
          properties: {
            ok: { type: "boolean" },
            state: { type: "string", enum: ["active", "migrating"] },
            host_peer_id: { type: "integer" },
            host_epoch: { type: "integer" },
            host_ready: { type: "boolean" },
            role_revoked: { type: "boolean" },
            netcode_key_hex: { type: ["string", "null"] },
            active_peer_ids: { type: "array", items: { type: "integer" } },
            players: { type: "array", items: { $ref: "#/components/schemas/RoomPlayerSummary" } },
          },
        },
        HostReadyRequest: {
          type: "object",
          required: ["peer_id", "host_epoch"],
          properties: {
            peer_id: { type: "integer" },
            relay_token: { type: "string" },
            host_epoch: { type: "integer" },
          },
        },
        LeaveRoomRequest: {
          type: "object",
          required: ["peer_id"],
          properties: {
            peer_id: { type: "integer" },
            relay_token: { type: "string" },
          },
        },
      },
    },
  };
}
