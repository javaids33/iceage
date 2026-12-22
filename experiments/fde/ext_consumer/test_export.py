from export import daily_totals


def test_daily_totals_sums_per_day():
    rows = [{"day": "2026-11-01", "amount": 10.0}, {"day": "2026-11-01", "amount": -2.5},
            {"day": "2026-11-02", "amount": 4.0}]
    assert daily_totals(rows) == {"2026-11-01": {"total": 7.5, "payments": 2},
                                  "2026-11-02": {"total": 4.0, "payments": 1}}
