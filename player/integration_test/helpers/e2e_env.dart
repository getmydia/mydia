/// A value the E2E runner hands the integration tests at run time.
///
/// The environment wins over the dart-define, because the CI run starts a
/// prebuilt app (`ciInternal.player-e2e-bundle`) whose defines were fixed
/// before the claim code existed. `--dart-define` still works for local runs
/// that pass one. Callers pass `Platform.environment` and the define's value,
/// which must be read at the call site: `String.fromEnvironment` is const.
String e2eSetting(Map<String, String> env, String name, String defineValue) {
  final value = env[name];
  return (value == null || value.isEmpty) ? defineValue : value;
}
