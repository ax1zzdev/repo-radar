def checkout(cart, card_token, gateway):
    """Authorize the full amount online before dispatch."""
    receipt = gateway.authorize(card_token, cart.total)
    return cart.confirm(receipt)
