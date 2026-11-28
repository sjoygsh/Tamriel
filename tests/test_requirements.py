"""Requirements listed on Nexus pages become queue entries before the mod."""
from nd import requirements
from nd.parser import ParsedEntry


def e(mid, name, order, sep="Outfits_separator"):
    return ParsedEntry(mod_id=mid, name=name, separator=sep, author=None, order=order)


REQS = {
    156420: [{"mod_id": 92989, "name": "UBE 2.0", "notes": "For this Body", "external": False},
             {"mod_id": 154912, "name": "QH Verdant Phoenix Cloth 3BA", "notes": "Original outfit, you need it to work.", "external": False},
             {"mod_id": 201, "name": "BodySlide and Outfit Studio", "notes": "Dont forget to build armor in Bodyslide!", "external": False}],
    153775: [{"mod_id": 122633, "name": "Heels Sound Volume", "notes": "Great combo to tweak sounds individually", "external": False}],
    999: [{"mod_id": 0, "name": "SexLab Framework", "notes": "", "external": True, "url": "https://www.loverslab.com/x"}],
}


def test_missing_requirement_is_queued_before_the_mod_in_its_section():
    out, notes = requirements.plan([e(10, "Other", 1), e(156420, "Verdant UBE", 2)], REQS, {92989, 201})
    assert [x.mod_id for x in out] == [10, 154912, 156420]
    added = out[1]
    assert added.separator == "Outfits_separator" and added.order == 2
    assert notes == [("info", "Added QH Verdant Phoenix Cloth 3BA (mod 154912): required by Verdant UBE.")]


def test_listed_or_installed_requirements_are_not_added():
    out, notes = requirements.plan([e(154912, "Base", 1), e(156420, "UBE", 2)], REQS, {92989, 201})
    assert [x.mod_id for x in out] == [154912, 156420] and notes == []


def test_optional_requirements_are_only_reported():
    out, notes = requirements.plan([e(153775, "Heels Sound", 1)], REQS, set())
    assert [x.mod_id for x in out] == [153775]
    assert notes[0][0] == "info" and "Optional for Heels Sound" in notes[0][1]


def test_off_site_requirements_are_reported_once_with_link():
    out, notes = requirements.plan([e(999, "A", 1), e(999, "A again", 2)], REQS, set())
    assert len(out) == 2
    assert notes == [("warn", "A needs SexLab Framework (https://www.loverslab.com/x), which is not on Nexus: get it by hand.")]


def test_warn_mode_queues_nothing():
    out, notes = requirements.plan([e(156420, "UBE", 1)], REQS, set(), mode="warn")
    assert [x.mod_id for x in out] == [156420]
    assert {n[0] for n in notes} == {"warn"} and len(notes) == 3


def test_requirements_of_requirements_are_followed():
    reqs = {1: [{"mod_id": 2, "name": "B", "notes": "", "external": False}],
            2: [{"mod_id": 3, "name": "C", "notes": "", "external": False}]}
    calls = []

    def fetch(ids):
        calls.append(ids)
        return {i: reqs.get(i, []) for i in ids}
    out, _ = requirements.with_requirements([e(1, "A", 1)], fetch, set())
    assert [x.mod_id for x in out] == [3, 2, 1]
    assert calls == [[1], [2], [3]]


def test_is_optional_wording():
    assert requirements.is_optional("Recommended for best results")
    assert requirements.is_optional("only if you use the CBBE version")
    assert not requirements.is_optional("Original outfit, you need it to work.")
    assert not requirements.is_optional("Hard requirement!")
