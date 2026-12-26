import '../../../domain/sources/item.dart';

/// Cards taken off a Continue Watching list before the server has answered,
/// by `ItemSummary.dismissRef`. The list itself is never edited, so a refused
/// removal returns its card to exactly where it was, and a refetch that lands
/// mid-flight cannot be undone by it.
class ContinueWatchingDismissals {
  /// True once the server accepted the removal.
  final Map<ItemRef, bool> _accepted = {};

  void hide(ItemRef key) => _accepted[key] = false;

  /// The server refused: the card shows again.
  void restore(ItemRef key) => _accepted.remove(key);

  void accept(ItemRef key) {
    if (_accepted.containsKey(key)) _accepted[key] = true;
  }

  /// [items] without the dismissed ones. An accepted dismissal is over once a
  /// list arrives without its card, so a title played again afterwards shows.
  ///
  /// [listed] is every card the servers list, for a row that shows only some:
  /// a card past its limit has not left the list.
  List<ItemSummary> visible(List<ItemSummary> items, {Set<ItemRef>? listed}) {
    listed ??= {for (final item in items) item.dismissRef};
    _accepted.removeWhere((key, done) => done && !listed!.contains(key));
    return [
      for (final item in items)
        if (!_accepted.containsKey(item.dismissRef)) item,
    ];
  }
}
