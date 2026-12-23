import type { TestKind } from "dashboard_domain/common";
import { RSC } from "./resource";

export const endpoints = {
  chat: ["POST /v1/chat/completions", RSC.CHECKS_API_CHAT_TEXT],
  responses: ["POST /v1/responses", RSC.CHECKS_API_RESPONSES_TEXT],
  messages: ["POST /v1/messages", RSC.CHECKS_API_MESSAGES_TEXT],
  embeddings: ["POST /v1/embeddings", RSC.CHECKS_API_EMBEDDINGS_TEXT],
  systemone: ["POST /v1/systemone", RSC.CHECKS_API_SYSTEMONE_TEXT],
  decisions: ["POST /v1/decisions", RSC.CHECKS_API_DECISIONS_TEXT],
  speech: ["POST /v1/audio/speech", RSC.CHECKS_API_SPEECH_TEXT],
  voices: ["GET /v1/audio/voices", RSC.CHECKS_API_VOICES_TEXT],
  transcriptions: ["POST /v1/audio/transcriptions", RSC.CHECKS_API_TRANSCRIPTIONS_TEXT],
  images: ["POST /v1/images/generations", RSC.CHECKS_API_IMAGES_TEXT],
  mesh: ["POST /v1/images/edits", RSC.CHECKS_API_MESH_TEXT],
  videos: ["POST /v1/videos", RSC.CHECKS_API_VIDEOS_TEXT]
} as const satisfies Record<Exclude<TestKind, "connectivity"> | "mesh", readonly [string, RSC]>;

export type Endpoint = keyof typeof endpoints;
export const endpointIds = Object.keys(endpoints) as Endpoint[];
