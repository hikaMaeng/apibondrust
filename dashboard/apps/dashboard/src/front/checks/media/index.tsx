import { useEffect, useState } from "react";
import { nativeApi } from "dashboard_domain/front";
import type { GeneratedImage, VideoJob } from "dashboard_domain/common";
import { t } from "../../i18n";
import { RSC } from "./resource";
import "./styles.css";

const videoStatuses = {
  queued: RSC.CHECKS_MEDIA_QUEUED_STATUS,
  in_progress: RSC.CHECKS_MEDIA_PROCESSING_STATUS,
  completed: RSC.CHECKS_MEDIA_COMPLETED_STATUS,
  failed: RSC.CHECKS_MEDIA_FAILED_STATUS,
  cancelled: RSC.CHECKS_MEDIA_CANCELLED_STATUS
} satisfies Record<VideoJob["status"], RSC>;

export function ImageResult({ image, number }: { image: GeneratedImage; number?: number }) {
  const [loadFailed, setLoadFailed] = useState(false);
  const source = `data:${image.mime};base64,${image.base64}`;
  return <div className="generated-media">
    {loadFailed
      ? <p className="notice-error">{t[RSC.CHECKS_MEDIA_PREVIEW_ALERT]}</p>
      : <img alt={t[RSC.CHECKS_MEDIA_IMAGE_LABEL]} src={source} onError={() => setLoadFailed(true)} />}
    <a href={source} download={`apibond${number ? "-" + number : ""}.${image.mime.split("/")[1]}`}>
      {t[RSC.CHECKS_MEDIA_DOWNLOAD_BUTTON]} {number}</a>
  </div>;
}

export function VideoResult({ initial }: { initial: VideoJob }) {
  const [job, setJob] = useState(initial);
  const [statusFailed, setStatusFailed] = useState(false);
  const [loadFailed, setLoadFailed] = useState(false);
  const active = job.status === "queued" || job.status === "in_progress";

  useEffect(() => {
    if (!active || statusFailed) return;
    let stopped = false;
    let failures = 0;
    let timer: ReturnType<typeof setTimeout>;

    function schedule() {
      timer = setTimeout(async () => {
        try {
          const next = await nativeApi.video(initial.id);
          if (stopped) return;
          failures = 0;
          setJob(next);
          if (next.status === "queued" || next.status === "in_progress") schedule();
        } catch {
          if (stopped) return;
          if (++failures < 3) schedule();
          else setStatusFailed(true);
        }
      }, 2000);
    }
    schedule();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [active, initial.id, statusFailed]);

  const content = `/api/native/videos/${encodeURIComponent(job.id)}/content`;
  return <div className="generated-media">
    <p>{t[videoStatuses[job.status]]} {active && job.progress !== undefined && <code>{job.progress}%</code>}</p>
    <code>{job.id}</code>
    {job.error && <p className="notice-error">{job.error}</p>}
    {statusFailed && <p className="notice-error">
      {t[RSC.CHECKS_MEDIA_STATUS_ALERT]}{" "}
      <button type="button" className="media-link" onClick={() => setStatusFailed(false)}>{t[RSC.CHECKS_MEDIA_RETRY_BUTTON]}</button>
    </p>}
    {job.status === "completed" && <>
      {loadFailed
        ? <p className="notice-error">{t[RSC.CHECKS_MEDIA_PREVIEW_ALERT]}</p>
        : <video controls playsInline preload="metadata" aria-label={t[RSC.CHECKS_MEDIA_VIDEO_LABEL]}
            src={content} onError={() => setLoadFailed(true)} />}
      <a href={content} download={`${job.id}.mp4`}>{t[RSC.CHECKS_MEDIA_DOWNLOAD_BUTTON]}</a>
    </>}
  </div>;
}
