Feature: Account status and available balance in the admin UI

  Scenario: The normal account page shows what a pending transfer leaves available
    Given a normal account exists for holder "as-ui-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "as-ui-01" with origin IFSC "HDFC0097001" and account number "9097001001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination, set amount 2000, mark as pending, and submit
    Then the normal account page shows available balance as "30.00"

  Scenario: The PB account page shows what a pending reversal leaves available
    Given a normal account exists for holder "as-ui-02"
    And the normal account has balance 5000
    And a "health" account exists for holder "as-ui-02" with origin IFSC "HDFC0097002" and account number "9097002001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 2000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I submit the reverse form
    Then the PB account page shows available others as "0.00"
    And the PB account page shows available total as "0.00"

  Scenario: Settle and resume a PB account
    Given a "health" account exists for holder "as-ui-03" with origin IFSC "HDFC0097003" and account number "9097003001"
    When I click "Settle" on the PB account page
    Then no confirmation was asked
    And the PB account page shows the status "settling"
    And the deposit link should not be visible
    And the withdrawal link should be visible
    When I click "Resume" on the PB account page
    Then the PB account page shows the status "active"

  Scenario: Closing a PB account asks for confirmation
    Given a "health" account exists for holder "as-ui-04" with origin IFSC "HDFC0097004" and account number "9097004001"
    When I click "Close" on the PB account page and dismiss the confirmation
    Then the confirmation asked "Close this account?"
    And the PB account page shows the status "active"

  Scenario: Freezing a PB account asks for confirmation
    Given a "health" account exists for holder "as-ui-05" with origin IFSC "HDFC0097005" and account number "9097005001"
    When I click "Freeze" on the PB account page and accept the confirmation
    Then the confirmation asked "Freeze this account?"
    And the PB account page shows the status "frozen"

  Scenario: A refused close shows the reason
    Given a "health" account exists for holder "as-ui-06" with origin IFSC "HDFC0097006" and account number "9097006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I click "Close" on the PB account page and accept the confirmation
    Then the page shows the status error "still holds"
    And the PB account page shows the status "active"

  Scenario: A normal account with money can't be closed
    Given a normal account exists for holder "as-ui-07"
    And the normal account has balance 5000
    When I click "Close" on the normal account page and accept the confirmation
    Then the confirmation asked "Close this account?"
    And the page shows the status error "still holds"
    And the normal account page shows the status "active"

  Scenario: An empty normal account closes
    Given a normal account exists for holder "as-ui-08"
    When I click "Close" on the normal account page and accept the confirmation
    Then the normal account page shows the status "closed"
