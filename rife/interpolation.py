import hashlib
import importlib.util
from pathlib import Path
import ssl
import tempfile
from urllib.request import urlopen


DISTILDRBA_MODEL_URL = "https://github.com/routineLife1/VS-DistilDRBA/releases/download/weights/v2_lite.pkl"
DISTILDRBA_MODEL_SHA256 = "9de2437c40928d13c48fff0d5e1021b78c8446d544143a964d56c8a2b387c3ed"


def model_download_ssl_context() -> ssl.SSLContext:
    context = ssl.create_default_context()
    try:
        import certifi
    except ImportError:
        return context
    context.load_verify_locations(cafile=certifi.where())
    return context


def ensure_distildrba_model(model_directory: str | None = None) -> Path:
    if model_directory is None:
        specification = importlib.util.find_spec('vsdrba_distilled')
        if specification is None or specification.origin is None:
            raise RuntimeError('DistilDRBA is not installed; run tools/install_distildrba.bat')
        directory = Path(specification.origin).parent / 'models'
    else:
        directory = Path(model_directory)
    destination = directory / "v2_lite.pkl"
    if destination.is_file():
        with destination.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() == DISTILDRBA_MODEL_SHA256:
                return destination
    directory.mkdir(parents=True, exist_ok=True)
    temporary_path = None
    try:
        with tempfile.NamedTemporaryFile(dir=directory, suffix=".download", delete=False) as target:
            temporary_path = Path(target.name)
            checksum = hashlib.sha256()
            with urlopen(DISTILDRBA_MODEL_URL, timeout=60,
                         context=model_download_ssl_context()) as response:
                while chunk := response.read(1024 * 1024):
                    target.write(chunk)
                    checksum.update(chunk)
        if checksum.hexdigest() != DISTILDRBA_MODEL_SHA256:
            raise RuntimeError("DistilDRBA v2_lite model SHA-256 verification failed")
        temporary_path.replace(destination)
    finally:
        if temporary_path is not None:
            temporary_path.unlink(missing_ok=True)
    return destination
