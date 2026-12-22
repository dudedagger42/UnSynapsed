use super::*;
const NIGHT: Time = [2026, 12, 31, 0, 4, 59, 20];
#[test]
fn field_tags_and_two_digit_clock_honor_twelve_hour_and_date() {
    let v = Values {
        cpu: Some(25),
        memory: Some(64),
        ..Default::default()
    };
    let mut l = Layout::basic();
    let a = l.frame(v, NIGHT).unwrap();
    assert_eq!(&a.parameters[..7], &[6, 0x15, 0x70, 0, 5, 0, 8]);
    assert_eq!(
        &a.parameters[7..],
        &[40, 10, 156, 10, 74, 23, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(a.values[1], 25);
    assert_eq!(a.values[21], 64);
    assert_eq!(&a.values[31..35], &[12, 4, 59, 0]);
    let mut noon = NIGHT;
    noon[3] = 12;
    assert_eq!(l.text(Field::Time, v, noon).as_deref(), Some("12:04 PM"));
    l.full_day = true;
    assert_eq!(&l.data(v, NIGHT).unwrap()[31..35], &[0, 4, 59, 2]);
    assert_eq!(Date::Day.text(noon), "31/12/2026");
    assert_eq!(Date::Year.text(noon), "2026/12/31");
}
#[test]
fn only_measured_fields_and_supported_displays() {
    let mut l = Layout::default();
    let mut v = Values {
        cpu: Some(40),
        gpu: Some(0),
        ..Default::default()
    };
    assert!(l.frame(v, NIGHT).is_err());
    v.cpu_temp = Some(738);
    v.gpu_temp = Some(553);
    l.fahrenheit = true;
    let report = l.frame(v, NIGHT).unwrap();
    assert_eq!(&report.values[5..9], &[2, 0, 165, 1]);
    assert_eq!(&report.values[15..19], &[4, 0, 132, 1]);
    l.pages[0][0] = Field::Keyboard;
    assert!(l.check(RECEIVER).is_err());
    assert!(l.check(692).is_ok());
    l.seconds = 9;
    assert!(l.check(692).is_err());
}
