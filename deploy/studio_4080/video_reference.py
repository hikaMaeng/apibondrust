"""Enable the built-in MiniMax H3 video reference input on Studio's OpenAI route."""
import hashlib
import os
import tempfile
from pathlib import Path

ROOT = Path.home()/".unsloth/studio/unsloth_studio/Lib/site-packages/studio/backend"
SAVE = Path(__file__).resolve().parents[2]/"work/reports/studio-ref2va-input"
EXPECTED = {
    "models/inference.py":"c96bb18eb9ec6b69c30799772f8e280b8a2938171469f2e552b4c45610906007",
    "routes/video.py":"c32f16cfd84e0eafd2927312b24719f0cb1d068ecef0030964916df09599f63e",
}


def replace(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Unexpected Studio source near {old!r}")
    return text.replace(old,new)


def model(text):
    # Reuse exactly the video and trim schema that the UI already uses.
    start=text.index("class VideoReferenceVideo(")
    end=text.index("class VideoGenerateRequest(",start)
    ref=text[start:end]
    text=text[:start]+text[end:]
    start=text.index("class VideoJobCreateRequest(")
    end=text.index("class VideoJobError(",start)
    part=text[start:end]
    part=replace(part,'    reference_images: Optional[list[str]] = Field(','''    reference_videos: Optional[list[VideoReferenceVideo]] = Field(None, max_length=3)
    reference_images: Optional[list[str]] = Field(''')
    part=replace(part,'        if self.last_frame and (self.reference_images or self.reference_audios):','''        if self.reference_videos:
            if len(self.reference_images or []) + len(self.reference_videos) + len(self.reference_audios or []) > 12:
                raise ValueError("MiniMax-H3 takes at most 12 references")
            for clip in self.reference_videos:
                if not clip.video.startswith("data:video/mp4;base64,"):
                    raise ValueError("reference_videos must contain inline MP4 data")
        if self.last_frame and (self.reference_images or self.reference_audios or self.reference_videos):''')
    return text[:start]+ref+part+text[end:]


def route(text):
    for old,new in [
        ('        reference = form.get("input_reference")','''        clips = [v for k,v in form.multi_items() if k in ("reference_videos","reference_videos[]")]
        if clips:
            if len(clips)>3:
                raise _openai_video_error(400,"At most three videos.",param="reference_videos")
            fields["reference_videos"] = []
            for item in clips:
                if isinstance(item, UploadFile):
                    raw = await item.read(24 * 1024**2 + 1)
                    if not raw or len(raw)>24*1024**2:
                        raise _openai_video_error(400,"Invalid video size.",param="reference_videos")
                    item = "data:video/mp4;base64," + base64.b64encode(raw).decode("ascii")
                fields["reference_videos"].append({"video":item})
        reference = form.get("input_reference")'''),
        ('for key in _VIDEO_CREATE_FIELDS + _VIDEO_CREATE_LISTS if key in data','for key in _VIDEO_CREATE_FIELDS + _VIDEO_CREATE_LISTS + ("reference_videos",) if key in data'),
        ('            ("reference_images", body.reference_images),','            ("reference_images", body.reference_images),\n            ("reference_videos", body.reference_videos),'),
        ('if body.reference_audios and not body.reference_images and reference is None:', 'if body.reference_audios and not body.reference_images and not body.reference_videos and reference is None:'),
        ('or bool(body.reference_images or inputs.reference_audios),','or bool(body.reference_images or body.reference_videos or inputs.reference_audios),'),
        ('                reference_images = body.reference_images,','                reference_images = body.reference_images,\n                reference_videos = [v.model_dump() for v in body.reference_videos or []] or None,'),
        ('            or body.reference_images\n','            or body.reference_images\n            or body.reference_videos\n'),
    ]:
        text=replace(text,old,new)
    return text


def install():
    changes=[]
    for path,func in zip(EXPECTED,[model,route]):
        target=ROOT/path
        orig=target.read_bytes()
        backup=SAVE/path
        source=backup.read_bytes() if backup.exists() else orig
        if hashlib.sha256(source).hexdigest() != EXPECTED[path]:
            raise RuntimeError(f"Unknown release: {path}")
        updated=func(source.decode("utf8").replace("\r\n","\n"))
        compile(updated,str(target),"exec")
        raw=(updated.replace("\n","\r\n") if b"\r\n" in source else updated).encode()
        if orig==raw:
            continue
        if source!=orig:
            raise RuntimeError(f"Local changes: {target}")
        backup.parent.mkdir(parents=True,exist_ok=True)
        if not backup.exists():
            with backup.open("xb") as f:
                f.write(orig)
        if backup.read_bytes()!=orig:
            raise RuntimeError("Backup verification failed")
        changes.append((target,orig,raw))
    for target,orig,raw in changes:
        if target.read_bytes()!=orig:
            raise RuntimeError(f"Concurrent edit: {target}")
        with tempfile.NamedTemporaryFile(dir=target.parent,delete=False) as f:
            f.write(raw)
        os.replace(f.name,target)
        print(target)


if __name__=="__main__":
    install()
