"""Invalid UI input never corrupts usable settings."""
import pytest
from nd import config


@pytest.mark.parametrize('updates', [
    {'edge_debug_port': 0}, {'edge_debug_port': 9222.5},
    {'candidate_count': None}, {'auto_pick_threshold': float('nan')},
    {'delay_between': -1}, {'download_timeout': 0},
    {'mods_dir': ''}, {'downloads_dir': None}, {'auto_launch_edge': 'true'},
])
def test_invalid_settings_preserve_saved_values(isolated_data, updates):
    config.save_settings({'candidate_count': 5})
    original = config.SETTINGS_FILE.read_bytes()
    with pytest.raises(ValueError):
        config.save_settings(updates)
    assert config.SETTINGS_FILE.read_bytes() == original
    assert config.settings['candidate_count'] == 5
