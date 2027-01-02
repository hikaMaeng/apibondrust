"""Model-specific controls for the dashboard's text-to-image test."""

import re


def image_profile(model):
    # See apps/dashboard/docs/api.md#image-and-video-generation.
    if model == "apple-image-playground":
        return {"kind": "apple", "maxImages": 4,
                "styles": ["animation", "emoji", "illustration", "sketch", "messages-background"]}
    if model.startswith("mac-"):
        return {"kind": "mac", "maxImages": 1, "maxGuidance": 30, "maxSeed": str(2**63 - 1),
                "maxPixels": 1536 * 1024,
                "samplers": ["euler", "euler_a", "dpm++2m", "heun", "dpm++2s_a", "lcm"]}
    if model.startswith("unsloth-"):
        return {"kind": "unsloth", "maxImages": 10, "maxGuidance": 20, "maxSeed": str(2**53 - 1)}
    return None


def validate_loras(adapters):
    if not isinstance(adapters, list) or len(adapters) > 8:
        raise ValueError("invalid adapters")
    ids = set()
    for adapter in adapters:
        if not isinstance(adapter, dict) or adapter.keys() - {"id", "weight"}:
            raise ValueError("invalid adapter")
        name = adapter.get("id")
        weight = adapter.get("weight", 1)
        if (not isinstance(name, str) or not name.strip() or len(name) > 512 or name in ids
                or type(weight) not in (float, int) or not 0 <= weight <= 2):
            raise ValueError("invalid adapter id or weight")
        ids.add(name)


def image_options(model, options):
    if not isinstance(options, dict):
        raise ValueError("invalid image options")
    output = {"response_format": "b64_json"}
    if not options:
        return output
    profile = image_profile(model)
    if not profile:
        raise ValueError("unsupported image options")
    kind = profile["kind"]
    integers = {"n": (1, profile["maxImages"])}
    choices = {}
    text = {}
    if kind == "apple":
        choices["style"] = profile["styles"]
    else:
        integers["steps"] = (1, 100)
        text["negative_prompt"] = 1200
        if kind == "mac":
            choices["sampler"] = profile["samplers"]
        else:
            choices.update(output_format=("png", "jpeg", "webp"), response_format=("b64_json", "url"))
            integers["output_compression"] = (0, 100)
            text["user"] = 200
    for key, value in options.items():
        if key in integers:
            low, high = integers[key]
            if type(value) is not int or not low <= value <= high:
                raise ValueError("invalid image integer")
        elif key in choices:
            if value not in choices[key]:
                raise ValueError("invalid image choice")
        elif key in text:
            if not isinstance(value, str) or len(value) > text[key]:
                raise ValueError("invalid image text")
        elif kind != "apple" and key == "size":
            if not isinstance(value, str) or not re.fullmatch(r"[0-9]{3,4}x[0-9]{3,4}", value):
                raise ValueError("invalid image size")
            width, height = map(int, value.split("x"))
            if (any(x % 16 or not 256 <= x <= 2048 for x in (width, height))
                    or kind == "mac" and width * height > profile["maxPixels"]):
                raise ValueError("invalid image dimensions")
        elif kind != "apple" and key == "seed":
            # The browser sends decimal text to preserve 64-bit Mac seeds.
            if not isinstance(value, str) or not re.fullmatch(r"-1|[0-9]{1,19}", value):
                raise ValueError("invalid seed")
            value = int(value)
        elif (kind == "mac" and key == "cfg_scale") or (kind == "unsloth" and key == "guidance"):
            if type(value) not in (int, float) or not 0 <= value <= profile["maxGuidance"]:
                raise ValueError("invalid guidance")
        elif kind == "unsloth" and key == "loras":
            validate_loras(value)
        else:
            raise ValueError("unknown image option")
        output[key] = value
    if "seed" in output and output["seed"] + output.get("n", 1) - 1 > int(profile["maxSeed"]):
        raise ValueError("seed out of range")
    if output.get("output_format", "png") == "png":
        if "output_compression" in output:
            raise ValueError("PNG does not use compression quality")
    elif output["response_format"] == "url":
        raise ValueError("only PNG supports URL responses")
    return output
