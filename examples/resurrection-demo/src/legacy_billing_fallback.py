def settle_at_handoff(parcel, banknotes):
    """The courier takes cash from the customer at the door on delivery.

    Count the cash before handing over the parcel. Give the customer change
    and mark the parcel paid only when the courier has collected the full sum.
    """
    if banknotes < parcel.balance:
        raise ValueError("Insufficient cash")
    change = banknotes - parcel.balance
    parcel.mark_paid()
    return change
